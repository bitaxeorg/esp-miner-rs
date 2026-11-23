//! The setup service over Bluetooth LE (`miner_core::ble_setup`): started once the setup access
//! point has been on 5 s without a station address, it advertises `Bitaxe-XXXX` (the access
//! point's last two MAC bytes) and serves the Wi-Fi network and first pool as characteristics;
//! stopped when the station gets an address.

use core::cell::RefCell;

use alloc::{boxed::Box, string::String};
use bt_hci::controller::ExternalController;
use defmt::{info, warn};
use embassy_futures::select::select3;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_time::{Duration, Timer};
use esp_hal::peripherals::BT;
use esp_radio::ble::controller::BleConnector;
use miner_core::ble_setup::{Action, Field, Setup, WriteError};
use trouble_host::prelude::*;

use crate::{net, settings, status};

/// The setup access point on this long without a station address: a boot that joins its network
/// in a few seconds starts no Bluetooth.
const GRACE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(100);
/// A restart asked for waits this long, so the status gets out first.
const RESTART_DELAY: Duration = Duration::from_millis(500);
const CONNECTIONS: usize = 1;
const L2CAP_CHANNELS: usize = 2;
/// HCI commands in flight.
const SLOTS: usize = 20;
/// The controller's default transmit power, advertised (dBm).
const TX_POWER_DBM: i8 = 9;
const SERVICE_UUID: [u8; 16] = [
    0x4b, 0x91, 0x31, 0xc3, 0xc9, 0xc5, 0xcc, 0x8f, 0x9e, 0x45, 0xb5, 0x1f, 0x01, 0xc2, 0xaf, 0x4f,
];

type Controller = ExternalController<BleConnector<'static>, SLOTS>;

#[gatt_server(connections_max = CONNECTIONS, mutex_type = NoopRawMutex, attribute_table_size = 40)]
struct Server {
    setup: SetupService,
}

#[gatt_service(uuid = "4fafc201-1fb5-459e-8fcc-c5c9c331914b")]
struct SetupService {
    #[descriptor(uuid = descriptors::CHARACTERISTIC_USER_DESCRIPTION, read, value = "WiFi SSID")]
    #[characteristic(
        uuid = "beb5483e-36e1-4688-b7f5-ea07361b26a8",
        read,
        write,
        write_without_response
    )]
    wifi_ssid: heapless::Vec<u8, 32>,
    #[descriptor(uuid = descriptors::CHARACTERISTIC_USER_DESCRIPTION, read, value = "WiFi Password")]
    #[characteristic(
        uuid = "beb5483e-36e1-4688-b7f5-ea07361b26a9",
        read,
        write,
        write_without_response
    )]
    wifi_password: heapless::Vec<u8, 64>,
    #[descriptor(uuid = descriptors::CHARACTERISTIC_USER_DESCRIPTION, read, value = "Pool URL")]
    #[characteristic(
        uuid = "beb5483e-36e1-4688-b7f5-ea07361b26aa",
        read,
        write,
        write_without_response
    )]
    pool_url: heapless::Vec<u8, 80>,
    #[descriptor(uuid = descriptors::CHARACTERISTIC_USER_DESCRIPTION, read, value = "Pool Port")]
    #[characteristic(
        uuid = "beb5483e-36e1-4688-b7f5-ea07361b26ab",
        read,
        write,
        write_without_response
    )]
    pool_port: heapless::Vec<u8, 5>,
    #[descriptor(uuid = descriptors::CHARACTERISTIC_USER_DESCRIPTION, read, value = "Pool User")]
    #[characteristic(
        uuid = "beb5483e-36e1-4688-b7f5-ea07361b26ac",
        read,
        write,
        write_without_response
    )]
    pool_user: heapless::Vec<u8, 80>,
    #[descriptor(uuid = descriptors::CHARACTERISTIC_USER_DESCRIPTION, read, value = "Pool Password")]
    #[characteristic(
        uuid = "beb5483e-36e1-4688-b7f5-ea07361b26ad",
        read,
        write,
        write_without_response
    )]
    pool_password: heapless::Vec<u8, 64>,
    #[descriptor(uuid = descriptors::CHARACTERISTIC_USER_DESCRIPTION, read, value = "Setup Status")]
    #[characteristic(uuid = "beb5483e-36e1-4688-b7f5-ea07361b26ae", read, notify)]
    status: heapless::Vec<u8, 64>,
    #[descriptor(uuid = descriptors::CHARACTERISTIC_USER_DESCRIPTION, read, value = "Command")]
    #[characteristic(
        uuid = "beb5483e-36e1-4688-b7f5-ea07361b26af",
        read,
        write,
        write_without_response
    )]
    command: heapless::Vec<u8, 16>,
}

impl Server<'_> {
    /// The field of a characteristic's value handle.
    fn field(&self, handle: u16) -> Option<Field> {
        let s = &self.setup;
        [
            (s.wifi_ssid.handle, Field::WifiSsid),
            (s.wifi_password.handle, Field::WifiPassword),
            (s.pool_url.handle, Field::PoolUrl),
            (s.pool_port.handle, Field::PoolPort),
            (s.pool_user.handle, Field::PoolUser),
            (s.pool_password.handle, Field::PoolPassword),
            (s.status.handle, Field::Status),
            (s.command.handle, Field::Command),
        ]
        .into_iter()
        .find(|(h, _)| *h == handle)
        .map(|(_, f)| f)
    }
}

/// The name advertised: `Bitaxe-` and the access point's last two MAC bytes.
fn device_name() -> heapless::String<16> {
    let mut name = heapless::String::new();
    let ssid = net::ap_ssid();
    let _ = name.push_str("Bitaxe-");
    let _ = name.push_str(ssid.trim_start_matches("Bitaxe_"));
    name
}

/// A random static address from the base MAC address (its two top bits set).
fn device_address() -> Address {
    let mac = esp_hal::efuse::base_mac_address();
    let mut bytes = [0u8; 6];
    for (b, m) in bytes.iter_mut().zip(mac.as_bytes().iter().rev()) {
        *b = *m;
    }
    bytes[5] |= 0xC0;
    Address::random(bytes)
}

/// Whether the device is in setup mode: the access point on, no station address.
fn setup_mode(station: &mut net::StationAddress) -> bool {
    status::with(|s| s.ap_enabled) && station.try_get().flatten().is_none()
}

/// Starts the setup service once the device has been in setup mode for [`GRACE`], and serves it
/// until the station gets an address; ends at once when the station has one first.
#[embassy_executor::task]
pub async fn ble_task(bt: BT<'static>) {
    let mut station = net::station_address();
    let mut since = 0u64;
    loop {
        if station.try_get().flatten().is_some() {
            return;
        }
        since = if setup_mode(&mut station) {
            since + POLL.as_millis()
        } else {
            0
        };
        if since >= GRACE.as_millis() {
            break;
        }
        Timer::after(POLL).await;
    }
    // on the heap: the task's future is static, and this runs only in setup mode
    Box::pin(run(bt, &mut station)).await;
    info!("setup Bluetooth stopped");
}

/// Serves the setup service until the station gets an address.
async fn run(bt: BT<'static>, station: &mut net::StationAddress) {
    let connector = match BleConnector::new(bt, Default::default()) {
        Ok(connector) => connector,
        Err(e) => {
            warn!("Bluetooth setup failed: {}", e);
            return;
        }
    };
    let controller: Controller = ExternalController::new(connector);
    let mut resources: Box<
        HostResources<Controller, DefaultPacketPool, CONNECTIONS, L2CAP_CHANNELS>,
    > = Box::new(HostResources::new());
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(device_address())
        .build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();
    let name = device_name();
    let server = match Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name: &name,
        appearance: &appearance::UNKNOWN,
    })) {
        Ok(server) => Box::new(server),
        Err(_) => {
            warn!("Bluetooth setup service failed");
            return;
        }
    };
    let (ssid, pool) = settings::with(|s| (s.ssid.clone(), s.pools[0].clone()));
    let setup = RefCell::new(Setup::new(&ssid, &pool));
    for field in miner_core::ble_setup::FIELDS {
        store(&server, field, setup.borrow().value(field));
    }
    info!("setup Bluetooth started as {}", name.as_str());
    select3(
        runner.run(),
        serve(&mut peripheral, &server, &setup, &name),
        net::station_up(station),
    )
    .await;
}

/// Writes `value` as `field`'s characteristic value.
fn store(server: &Server<'_>, field: Field, value: &str) {
    let bytes = value.as_bytes();
    let s = &server.setup;
    macro_rules! put {
        ($characteristic:expr, $len:literal) => {{
            let value = heapless::Vec::<u8, $len>::from_slice(&bytes[..bytes.len().min($len)])
                .unwrap_or_default();
            let _ = server.set(&$characteristic, &value);
        }};
    }
    match field {
        Field::WifiSsid => put!(s.wifi_ssid, 32),
        Field::WifiPassword => put!(s.wifi_password, 64),
        Field::PoolUrl => put!(s.pool_url, 80),
        Field::PoolPort => put!(s.pool_port, 5),
        Field::PoolUser => put!(s.pool_user, 80),
        Field::PoolPassword => put!(s.pool_password, 64),
        Field::Status => put!(s.status, 64),
        Field::Command => put!(s.command, 16),
    }
}

/// Advertises, then serves each connection in turn.
async fn serve(
    peripheral: &mut Peripheral<'_, Controller, DefaultPacketPool>,
    server: &Server<'_>,
    setup: &RefCell<Setup>,
    name: &str,
) {
    let mut adv_data = [0u8; 31];
    let mut scan_data = [0u8; 31];
    let (Ok(adv_len), Ok(scan_len)) = (
        AdStructure::encode_slice(
            &[
                AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
                AdStructure::TxPowerLevel(TX_POWER_DBM),
                AdStructure::CompleteLocalName(name.as_bytes()),
            ],
            &mut adv_data,
        ),
        AdStructure::encode_slice(
            &[AdStructure::CompleteServiceUuids128(&[SERVICE_UUID])],
            &mut scan_data,
        ),
    ) else {
        warn!("Bluetooth advertisement too long");
        return;
    };
    loop {
        let advertiser = match peripheral
            .advertise(
                &Default::default(),
                Advertisement::ConnectableScannableUndirected {
                    adv_data: &adv_data[..adv_len],
                    scan_data: &scan_data[..scan_len],
                },
            )
            .await
        {
            Ok(advertiser) => advertiser,
            Err(_) => {
                warn!("Bluetooth advertising failed");
                Timer::after_secs(1).await;
                continue;
            }
        };
        let connection = match advertiser.accept().await {
            Ok(connection) => connection,
            Err(_) => continue,
        };
        let Ok(connection) = connection.with_attribute_server(server) else {
            continue;
        };
        info!("setup Bluetooth: a client connected");
        exchange(&connection, server, setup).await;
    }
}

/// Answers a client until it disconnects: reads from the setup state, writes staged into it and
/// carried out, the status notified when it changes.
async fn exchange(
    connection: &GattConnection<'_, '_, DefaultPacketPool>,
    server: &Server<'_>,
    setup: &RefCell<Setup>,
) {
    loop {
        let event = match connection.next().await {
            GattConnectionEvent::Disconnected { .. } => return,
            GattConnectionEvent::Gatt { event } => event,
            _ => continue,
        };
        match event {
            GattEvent::Read(read) => match server.field(read.handle()) {
                Some(field) => {
                    let mut value = heapless::Vec::<u8, 80>::new();
                    let _ = value.extend_from_slice(setup.borrow().value(field).as_bytes());
                    if let Ok(reply) = read.accept_unprocessed(value.as_slice()) {
                        reply.send().await;
                    }
                }
                None => {
                    if let Ok(reply) = read.accept() {
                        reply.send().await;
                    }
                }
            },
            GattEvent::Write(write) => {
                let Some(field) = server.field(write.handle()) else {
                    if let Ok(reply) = write.accept() {
                        reply.send().await;
                    }
                    continue;
                };
                let ap_on = status::with(|s| s.ap_enabled);
                let result =
                    write.with_data(|_, data| setup.borrow_mut().write(field, data, ap_on));
                let reply = match result {
                    Ok(_) => write.accept(),
                    Err(WriteError::NotPermitted) => {
                        write.reject(AttErrorCode::WRITE_NOT_PERMITTED)
                    }
                    Err(WriteError::TooLong) => {
                        write.reject(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH)
                    }
                    Err(WriteError::NotText) => write.reject(AttErrorCode::VALUE_NOT_ALLOWED),
                };
                if let Ok(reply) = reply {
                    reply.send().await;
                }
                if result == Ok(Action::Apply) {
                    apply(setup).await;
                }
                if result.is_ok() {
                    let status = String::from(setup.borrow().status());
                    store(server, Field::Status, &status);
                    let mut value = heapless::Vec::<u8, 64>::new();
                    let _ = value.extend_from_slice(status.as_bytes());
                    let _ = server.setup.status.notify(connection, &value, true).await;
                }
                if result == Ok(Action::Restart) {
                    Timer::after(RESTART_DELAY).await;
                    esp_hal::system::software_reset();
                }
            }
            other => {
                if let Ok(reply) = other.accept() {
                    reply.send().await;
                }
            }
        }
    }
}

/// Saves the staged values: the Wi-Fi network, and the first pool.
async fn apply(setup: &RefCell<Setup>) {
    let pool = settings::with(|s| s.pools[0].clone());
    let applied = setup.borrow_mut().apply(&pool);
    let Some(applied) = applied else {
        return;
    };
    let saved = settings::update(|s| {
        if let Some(ssid) = applied.wifi_ssid {
            s.ssid = ssid;
        }
        if let Some(password) = applied.wifi_password {
            s.wifi_pass = password;
        }
        if let Some(pool) = applied.pool {
            s.pools[0] = pool;
        }
    })
    .await;
    if saved.is_err() {
        warn!("setup Bluetooth: saving the settings failed");
    }
}
