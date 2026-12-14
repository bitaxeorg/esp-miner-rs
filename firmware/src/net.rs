//! WiFi: the station connection and the setup access point, their state for the interfaces,
//! scans, signal strength, and the services of the access point (DHCP, captive DNS) and of the
//! station (mDNS).

use core::{
    fmt::Write as _,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
};

use defmt::{debug, warn};
use edge_nal::UdpSplit;
use edge_nal_embassy::{Udp, UdpBuffers};
use embassy_futures::select::{select, select3, Either, Either3};
use embassy_net::{Ipv4Cidr, Stack};
use embassy_sync::{
    blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex},
    signal::Signal,
    watch::{Receiver, Watch},
};
use embassy_time::{with_timeout, Duration, Instant, Timer};
use esp_radio::wifi::{
    ap::AccessPointConfig, scan::ScanConfig, sta::StationConfig, AuthenticationMethodConfig,
    Config, ConnectionError, WifiController,
};
use heapless::{String, Vec};

use crate::{settings, status, wlog};

/// Networks a scan reports.
pub const SCAN_MAX: usize = 20;
const SCAN_TIMEOUT: Duration = Duration::from_secs(15);
const RETRY_DELAY: Duration = Duration::from_secs(5);
/// Address of the setup access point.
pub const AP_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 4, 1);
pub const AP_PREFIX: u8 = 24;

pub struct Network {
    pub ssid: String<32>,
    pub rssi: i8,
    /// Authentication mode, numbered as the stock firmware reports it.
    pub authmode: u8,
}

static SCAN_REQUEST: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static SCAN_RESULT: Signal<CriticalSectionRawMutex, Option<Vec<Network, SCAN_MAX>>> = Signal::new();
/// Signaled when the station gets an address: the access point goes off.
static STATION_UP: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Signaled each time the station connects.
static CONNECTED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The longest the station's address is held back while the access point goes off.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(10);
/// Tasks waiting on [`STATION_ADDRESS`].
const STATION_WAITERS: usize = 3;
/// The station's address, `None` without one. A stack keeps one waker for its configuration, so
/// tasks waiting on it together wake each other in a loop: only [`address_task`] waits on the
/// station stack, and the other tasks wait on this.
static STATION_ADDRESS: Watch<CriticalSectionRawMutex, Option<Ipv4Cidr>, STATION_WAITERS> =
    Watch::new_with(None);

/// A task's view of the station's address.
pub type StationAddress =
    Receiver<'static, CriticalSectionRawMutex, Option<Ipv4Cidr>, STATION_WAITERS>;

/// A view of the station's address, for one waiting task.
pub fn station_address() -> StationAddress {
    STATION_ADDRESS.receiver().unwrap()
}

/// Waits for the station to have an address, and returns it.
pub async fn station_up(station: &mut StationAddress) -> Ipv4Cidr {
    loop {
        if let Some(address) = station.get().await {
            return address;
        }
        station.changed().await;
    }
}

/// Waits for the station to lose its address.
pub async fn station_down(station: &mut StationAddress) {
    station.get_and(Option::is_none).await;
}
/// Signaled by a long press of the button: the access point goes on or off.
pub static TOGGLE_AP: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Signaled when the host name changes: mDNS answers the new one at once (DHCP takes it at the
/// next start).
pub static HOSTNAME_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// RSSI of the access point the station is connected to (dBm), `None` when not connected.
pub fn wifi_rssi() -> Option<i8> {
    let mut rssi: esp_wifi_sys_esp32s3::c_types::c_int = 0;
    // SAFETY: the Wi-Fi driver writes the RSSI to `rssi`, which outlives the call.
    let err = unsafe { esp_wifi_sys_esp32s3::include::esp_wifi_sta_get_rssi(&mut rssi) };
    (err == 0).then_some(rssi as i8)
}

/// Clients connected to the setup access point (0 when it is off).
pub fn ap_clients() -> usize {
    // SAFETY: a plain C struct, valid when zeroed; the Wi-Fi driver fills it during the call.
    let mut list: esp_wifi_sys_esp32s3::include::wifi_sta_list_t = unsafe { core::mem::zeroed() };
    // SAFETY: `list` outlives the call.
    let err = unsafe { esp_wifi_sys_esp32s3::include::esp_wifi_ap_get_sta_list(&mut list) };
    if err == 0 {
        list.num.max(0) as usize
    } else {
        0
    }
}

/// SSID of the setup access point: the brand (`Bitaxe_`, `NerdAxe_`) and the last two bytes of
/// its MAC address.
pub fn ap_ssid() -> String<16> {
    let mac = esp_hal::efuse::base_mac_address();
    let b = mac.as_bytes();
    let mut ssid = String::new();
    // the access point's MAC is the base one plus one
    let _ = write!(
        ssid,
        "{}_{:02X}{:02X}",
        env!("BOARD_BRAND"),
        b[4],
        b[5].wrapping_add(1)
    );
    ssid
}

/// The station configuration, from the settings.
pub fn station_config() -> StationConfig {
    let (ssid, password) = settings::with(|s| (s.ssid.clone(), s.wifi_pass.clone()));
    let authentication = if password.is_empty() {
        AuthenticationMethodConfig::Open
    } else {
        AuthenticationMethodConfig::WpaWpa2Personal(
            password.as_str().try_into().unwrap_or_default(),
        )
    };
    StationConfig::default()
        .with_ssid(ssid.as_str().try_into().unwrap_or_default())
        .with_authentication(authentication)
}

/// The open setup access point, on channel 1.
pub fn ap_config() -> AccessPointConfig {
    AccessPointConfig::default()
        .with_ssid(ap_ssid().as_str().try_into().unwrap_or_default())
        .with_channel(1)
        .with_authentication(AuthenticationMethodConfig::Open)
}

/// The networks in range, `None` if the scan failed.
pub async fn scan() -> Option<Vec<Network, SCAN_MAX>> {
    SCAN_RESULT.reset();
    SCAN_REQUEST.signal(());
    with_timeout(SCAN_TIMEOUT, SCAN_RESULT.wait())
        .await
        .ok()
        .flatten()
}

async fn do_scan(controller: &mut WifiController<'static>) -> Option<Vec<Network, SCAN_MAX>> {
    let found = match controller
        .scan_async(&ScanConfig::default().with_max(SCAN_MAX))
        .await
    {
        Ok(found) => found,
        Err(e) => {
            warn!("wifi scan failed: {}", e);
            return None;
        }
    };
    let mut networks = Vec::new();
    for ap in found.iter().filter(|ap| !ap.ssid.is_empty()) {
        let mut ssid = String::new();
        for c in ap.ssid.as_str().chars() {
            if ssid.push(c).is_err() {
                break;
            }
        }
        let authmode = ap.auth_method.map_or(0, |m| m as u8);
        if networks
            .push(Network {
                ssid,
                rssi: ap.signal_strength,
                authmode,
            })
            .is_err()
        {
            break;
        }
    }
    Some(networks)
}

fn set_wifi_status(text: &str) {
    status::update(|s| status::set_str(&mut s.wifi_status, text));
}

/// Turns the access point on or off, keeping the station.
fn set_ap(controller: &mut WifiController<'static>, on: bool) {
    let config = if on {
        Config::AccessPointStation(station_config(), ap_config())
    } else {
        Config::Station(station_config())
    };
    match controller.set_config(&config) {
        Ok(()) => {
            wlog!(
                Info,
                "wifi",
                "access point {}",
                if on { "on" } else { "off" }
            );
            status::update(|s| s.ap_enabled = on);
        }
        Err(e) => warn!("switching the access point failed: {}", e),
    }
}

/// Follows the station's IPv4 address, checked every [`ADDRESS_CHECK`]: the stack's own
/// "configuration up" also counts the static IPv6 link-local address, there from the start.
#[embassy_executor::task]
pub async fn address_task(stack: Stack<'static>) {
    let station = STATION_ADDRESS.sender();
    let mut last = None;
    loop {
        let address = stack.config_v4().map(|c| c.address);
        if address != last {
            if let Some(a) = address {
                wlog!(Info, "wifi", "address {}", a);
                if status::with(|s| s.ap_enabled) {
                    // The access point goes off first: that restarts the radio, which drops the
                    // station and its address. The address is given to the other tasks once the
                    // station has connected again, so that no connection starts meanwhile.
                    CONNECTED.reset();
                    STATION_UP.signal(());
                    let _ = with_timeout(SWITCH_TIMEOUT, CONNECTED.wait()).await;
                    Timer::after(ADDRESS_CHECK).await;
                    continue;
                }
            }
            last = address;
            status::update(|s| s.ipv4 = address);
            station.send(address);
        }
        Timer::after(ADDRESS_CHECK).await;
    }
}

const ADDRESS_CHECK: Duration = Duration::from_millis(500);

/// Keeps the station connected, retrying every 5 s, runs the scans asked for, and keeps the
/// setup access point on while the station has no address.
#[embassy_executor::task]
pub async fn connection_task(mut controller: WifiController<'static>, configured: bool) {
    status::update(|s| {
        s.ap_enabled = true;
        status::set_str(&mut s.ap_ssid, &ap_ssid());
    });
    let mut retries: u32 = 0;
    let mut ap = true;
    loop {
        if !configured {
            set_wifi_status("No Wi-Fi configured");
            match select(SCAN_REQUEST.wait(), TOGGLE_AP.wait()).await {
                Either::First(()) => SCAN_RESULT.signal(do_scan(&mut controller).await),
                Either::Second(()) => {}
            }
            continue;
        }
        if ap && ap_clients() > 0 {
            // trying the station would take the radio off the access point's channel, away from
            // the client setting the miner up
            set_wifi_status("Config AP connected!");
            match select3(
                Timer::after(RETRY_DELAY),
                SCAN_REQUEST.wait(),
                TOGGLE_AP.wait(),
            )
            .await
            {
                Either3::Second(()) => SCAN_RESULT.signal(do_scan(&mut controller).await),
                Either3::Third(()) => {
                    ap = !ap;
                    set_ap(&mut controller, ap);
                }
                Either3::First(()) => {}
            }
            continue;
        }
        set_wifi_status("Connecting...");
        match select3(
            controller.connect_async(),
            SCAN_REQUEST.wait(),
            TOGGLE_AP.wait(),
        )
        .await
        {
            Either3::First(Ok(_)) => {
                retries = 0;
                set_wifi_status("Connected!");
                wlog!(Info, "wifi", "connected");
                CONNECTED.signal(());
                // Switching the access point changes the Wi-Fi mode, which restarts the radio:
                // the station connects again, and that is not a disconnection.
                let switched = loop {
                    match select3(
                        controller.wait_for_disconnect_async(),
                        SCAN_REQUEST.wait(),
                        select(STATION_UP.wait(), TOGGLE_AP.wait()),
                    )
                    .await
                    {
                        Either3::First(_) => break false,
                        Either3::Second(()) => {
                            let result = do_scan(&mut controller).await;
                            SCAN_RESULT.signal(result);
                        }
                        Either3::Third(Either::First(())) => {
                            if ap {
                                ap = false;
                                set_ap(&mut controller, false);
                                break true;
                            }
                        }
                        Either3::Third(Either::Second(())) => {
                            ap = !ap;
                            set_ap(&mut controller, ap);
                            break true;
                        }
                    }
                };
                if !switched {
                    wlog!(Warn, "wifi", "disconnected");
                    if !ap {
                        ap = true;
                        set_ap(&mut controller, true);
                    }
                }
            }
            Either3::First(Err(e)) => {
                retries += 1;
                // the reason only: the whole error does not fit the status
                let mut text = String::<48>::new();
                let _ = match e {
                    ConnectionError::Failed(info) => {
                        write!(text, "{:?} (retry #{})", info.reason, retries)
                    }
                    e => write!(text, "{:?} (retry #{})", e, retries),
                };
                debug!("wifi connection failed: {}", text.as_str());
                set_wifi_status(&text);
                if let Either::Second(()) =
                    select(Timer::after(RETRY_DELAY), SCAN_REQUEST.wait()).await
                {
                    SCAN_RESULT.signal(do_scan(&mut controller).await);
                }
            }
            Either3::Second(()) => {
                // the driver does not scan while it connects
                let _ = controller.disconnect_async().await;
                let result = do_scan(&mut controller).await;
                SCAN_RESULT.signal(result);
            }
            Either3::Third(()) => {
                ap = !ap;
                set_ap(&mut controller, ap);
            }
        }
    }
}

/// Leases the setup access point's clients an address, pointing them to it for DNS.
#[embassy_executor::task]
pub async fn dhcp_task(stack: Stack<'static>) {
    let buffers: UdpBuffers<1, 600, 600, 2> = UdpBuffers::new();
    let udp = Udp::new(stack, &buffers);
    let start = Instant::now();
    let mut server =
        edge_dhcp::server::Server::<_, 8>::new(move || start.elapsed().as_secs(), AP_ADDRESS);
    let mut gateway = [AP_ADDRESS; 1];
    let mut options = edge_dhcp::server::ServerOptions::new(AP_ADDRESS, Some(&mut gateway));
    let dns = [AP_ADDRESS];
    options.dns = &dns;
    let mut buffer = [0u8; 600];
    loop {
        let bound = edge_nal::UdpBind::bind(
            &udp,
            SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::UNSPECIFIED,
                edge_dhcp::io::DEFAULT_SERVER_PORT,
            )),
        )
        .await;
        match bound {
            Ok(mut socket) => {
                if let Err(e) =
                    edge_dhcp::io::server::run(&mut server, &options, &mut socket, &mut buffer)
                        .await
                {
                    warn!("DHCP server: {}", defmt::Debug2Format(&e));
                }
            }
            Err(e) => warn!("DHCP server bind: {}", defmt::Debug2Format(&e)),
        }
        Timer::after(RETRY_DELAY).await;
    }
}

/// Answers every name with the access point's address, so that clients open the setup page.
#[embassy_executor::task]
pub async fn captive_dns_task(stack: Stack<'static>) {
    let buffers: UdpBuffers<1, 512, 512, 2> = UdpBuffers::new();
    let udp = Udp::new(stack, &buffers);
    let mut tx = [0u8; 512];
    let mut rx = [0u8; 512];
    loop {
        if let Err(e) = edge_captive::io::run(
            &udp,
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 53)),
            &mut tx,
            &mut rx,
            AP_ADDRESS,
            core::time::Duration::from_secs(60),
        )
        .await
        {
            warn!("captive DNS: {}", defmt::Debug2Format(&e));
        }
        Timer::after(RETRY_DELAY).await;
    }
}

/// The address of another host that answers for `<hostname>.local`, asked once for a second.
async fn name_taken(stack: Stack<'_>, hostname: &str, ip: Ipv4Addr) -> Option<Ipv4Addr> {
    let mut query = [0u8; 96];
    let len = miner_core::mdns::query_a(hostname, &mut query)?;
    let mut rx_meta = [embassy_net::udp::PacketMetadata::EMPTY; 2];
    let mut tx_meta = [embassy_net::udp::PacketMetadata::EMPTY; 1];
    let (mut rx, mut tx) = ([0u8; 512], [0u8; 128]);
    let mut socket =
        embassy_net::udp::UdpSocket::new(stack, &mut rx_meta, &mut rx, &mut tx_meta, &mut tx);
    socket.bind(0).ok()?;
    socket
        .send_to(&query[..len], (Ipv4Addr::new(224, 0, 0, 251), 5353))
        .await
        .ok()?;
    let deadline = Instant::now() + NAME_CHECK;
    let mut packet = [0u8; 512];
    loop {
        let (n, _) = embassy_time::with_deadline(deadline, socket.recv_from(&mut packet))
            .await
            .ok()?
            .ok()?;
        if let Some(address) = miner_core::mdns::answer_a(&packet[..n], hostname) {
            let address = Ipv4Addr::from(address);
            if address != ip {
                return Some(address);
            }
        }
    }
}

/// How long other hosts are given to answer for the miner's name.
const NAME_CHECK: Duration = Duration::from_secs(1);

/// Answers `<hostname>.local` with the station's address, and announces the web interface as a
/// DNS-SD service: `_http._tcp` on port 80, subtype `_axeos`, with the board, family, ASIC,
/// ASIC count and firmware version in its TXT record. A name another host already answers for
/// gets `-` and the last two bytes of the MAC address appended, and saved.
#[embassy_executor::task]
pub async fn mdns_task(stack: Stack<'static>, rng: esp_hal::rng::Rng) {
    let buffers: UdpBuffers<1, 768, 768, 2> = UdpBuffers::new();
    let udp = Udp::new(stack, &buffers);
    let mut station = station_address();
    loop {
        let ip = station_up(&mut station).await.address();
        let mut hostname = settings::with(|s| s.hostname.clone());
        if let Some(other) = name_taken(stack, &hostname, ip).await {
            let mac = esp_hal::efuse::base_mac_address();
            let mac = mac.as_bytes();
            let mut suffix = heapless::String::<5>::new();
            let _ = write!(suffix, "-{:02x}{:02x}", mac[4], mac[5]);
            // once: a name with the suffix already is this miner's
            if !hostname.ends_with(suffix.as_str()) {
                let renamed = alloc::format!("{hostname}{suffix}");
                wlog!(
                    Warn,
                    "mdns",
                    "{}.local is taken by {}: renamed {}",
                    hostname,
                    other,
                    renamed
                );
                let new = renamed.clone();
                let _ = settings::update(|s| s.hostname = new).await;
                hostname = renamed;
            }
        }
        let socket = edge_mdns::io::bind(
            &udp,
            edge_mdns::io::IPV4_DEFAULT_SOCKET,
            Some(Ipv4Addr::UNSPECIFIED),
            None,
        )
        .await;
        let mut socket = match socket {
            Ok(socket) => socket,
            Err(e) => {
                warn!("mDNS bind: {}", defmt::Debug2Format(&e));
                Timer::after(RETRY_DELAY).await;
                continue;
            }
        };
        let (recv, send) = socket.split();
        let host = edge_mdns::host::Host {
            hostname: &hostname,
            ipv4: ip,
            ipv6: crate::web::station_ipv6(),
            ttl: edge_mdns::domain::base::Ttl::from_secs(60),
        };
        let mac = esp_hal::efuse::base_mac_address();
        let mac = mac.as_bytes();
        let mut instance = heapless::String::<64>::new();
        let _ = write!(
            instance,
            "{} {} ({:02X}{:02X})",
            env!("BOARD_TITLE"),
            env!("BOARD_VERSION"),
            mac[4],
            mac[5]
        );
        let mut asic_count = heapless::String::<4>::new();
        let _ = write!(asic_count, "{}", crate::board::ASIC_COUNT);
        let txt = [
            ("board", env!("BOARD_VERSION")),
            ("family", env!("BOARD_NAME")),
            ("asic", crate::board::ASIC_MODEL),
            ("asic_count", asic_count.as_str()),
            ("fw_version", env!("CARGO_PKG_VERSION")),
        ];
        let service = edge_mdns::host::Service {
            name: &instance,
            priority: 0,
            weight: 0,
            service: "_http",
            protocol: "_tcp",
            port: 80,
            service_subtypes: &["_axeos"],
            txt_kvs: &txt,
        };
        let answers = edge_mdns::NoHostAnswers
            .chain(&host)
            .chain(edge_mdns::host::ServiceAnswers::new(&host, &service));
        let signal = Signal::<NoopRawMutex, ()>::new();
        let recv_buf = edge_mdns::buf::VecBufAccess::<NoopRawMutex, 768>::new();
        let send_buf = edge_mdns::buf::VecBufAccess::<NoopRawMutex, 768>::new();
        let mdns = edge_mdns::io::Mdns::<_, _, _, _, _, NoopRawMutex>::new(
            Some(Ipv4Addr::UNSPECIFIED),
            None,
            recv,
            send,
            &recv_buf,
            &send_buf,
            rng,
            &signal,
        );
        wlog!(
            Info,
            "mdns",
            "answering {}.local, announcing {}",
            hostname.as_str(),
            instance.as_str()
        );
        HOSTNAME_CHANGED.reset();
        if let Either3::First(Err(e)) = select3(
            mdns.run(edge_mdns::HostAnswersMdnsHandler::new(&answers)),
            station_down(&mut station),
            HOSTNAME_CHANGED.wait(),
        )
        .await
        {
            warn!("mDNS: {}", defmt::Debug2Format(&e));
        }
    }
}
