//! The Bitaxe Accessory Port: an accessory on UART2 (TX GPIO39, RX GPIO40, 115200 baud) reads
//! values, subscribes to them and changes settings, in `miner_core::bap` sentences. Without a
//! station connection only the Wi-Fi settings can be set, and the miner says so every 5 s.

use core::{cell::RefCell, fmt::Write as _};

use embassy_futures::join::join;
use embassy_sync::{blocking_mutex::raw::NoopRawMutex, mutex::Mutex};
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::Write;
use esp_hal::{
    uart::{UartRx, UartTx},
    Async,
};
use heapless::String;
use miner_core::{
    bap::{self, parameter, sentence, Command, Subscriptions, MAX_SENTENCE},
    units::diff_suffix,
};

use crate::{board, settings, status, wlog};

type Tx = Mutex<NoopRawMutex, UartTx<'static, Async>>;

/// What the accessory subscribed to, and the values last sent for them.
struct State {
    subscriptions: Subscriptions,
    sent: heapless::Vec<(&'static str, String<64>), 16>,
    /// The last sentence handled and when: a repeat within a second is dropped.
    last: (String<MAX_SENTENCE>, Option<Instant>),
}

const AP_MESSAGE_EVERY: Duration = Duration::from_secs(5);
const REPEAT_WINDOW: Duration = Duration::from_secs(1);

async fn send(tx: &Tx, command: Command, parameter: &str, value: &str) {
    if let Some(s) = sentence(command, parameter, value) {
        let _ = tx.lock().await.write_all(s.as_bytes()).await;
    }
}

fn connected() -> bool {
    status::with(|s| s.ipv4.is_some())
}

fn text(args: core::fmt::Arguments) -> String<64> {
    let mut s = String::new();
    let _ = s.write_fmt(args);
    s
}

#[embassy_executor::task]
pub async fn bap_task(rx: UartRx<'static, Async>, mut tx: UartTx<'static, Async>) {
    let _ = tx.write_all(b"BAP UART Interface Initialized\r\n").await;
    let tx = Mutex::new(tx);
    let state = RefCell::new(State {
        subscriptions: Subscriptions::default(),
        sent: heapless::Vec::new(),
        last: (String::new(), None),
    });
    join(receive(rx, &tx, &state), updates(&tx, &state)).await;
}

/// Reads sentences, from `$` to the end of the line, and handles them.
async fn receive(mut rx: UartRx<'static, Async>, tx: &Tx, state: &RefCell<State>) {
    let mut line = String::<MAX_SENTENCE>::new();
    let mut buf = [0u8; 64];
    loop {
        let Ok(n) = embedded_io_async::Read::read(&mut rx, &mut buf).await else {
            continue;
        };
        for &byte in &buf[..n] {
            match byte {
                b'$' => {
                    line.clear();
                    let _ = line.push('$');
                }
                b'\n' if !line.is_empty() => {
                    handle(&line, tx, state).await;
                    line.clear();
                }
                // a line too long for a sentence is dropped
                _ if !line.is_empty() && line.push(char::from(byte)).is_err() => line.clear(),
                _ => {}
            }
        }
    }
}

async fn handle(line: &str, tx: &Tx, state: &RefCell<State>) {
    let line = line.trim_end();
    {
        let mut s = state.borrow_mut();
        let repeat = s.last.0 == line && s.last.1.is_some_and(|t| t.elapsed() < REPEAT_WINDOW);
        s.last = (
            String::try_from(line).unwrap_or_default(),
            Some(Instant::now()),
        );
        if repeat {
            return;
        }
    }
    let Some(message) = bap::parse(line) else {
        return;
    };
    let name = message.parameter;
    match message.command {
        Command::Req => {
            if !connected() {
                send(tx, Command::Err, name, "ap_mode_no_requests").await;
            } else {
                request(tx, name).await;
            }
        }
        Command::Sub => {
            if !connected() {
                send(tx, Command::Err, name, "ap_mode_no_subscriptions").await;
            } else if let Some(p) = parameter(name) {
                {
                    let mut s = state.borrow_mut();
                    s.subscriptions
                        .subscribe(p, message.value, Instant::now().as_millis());
                    // sent again at once
                    let keys = keys_of(name);
                    s.sent.retain(|(key, _)| !keys.contains(key));
                }
                send(tx, Command::Ack, name, "subscribed").await;
            }
        }
        Command::Unsub => {
            if let Some(p) = parameter(name) {
                state.borrow_mut().subscriptions.unsubscribe(p);
                send(tx, Command::Ack, name, "unsubscribed").await;
            }
        }
        Command::Set => set(tx, name, message.value).await,
        _ => {}
    }
}

/// The values a subscription sends.
fn keys_of(name: &str) -> &'static [&'static str] {
    match name {
        "hashrate" => &["hashrate"],
        "temperature" => &["chipTemp", "vrTemp"],
        "power" => &["power"],
        "voltage" => &["voltage"],
        "current" => &["current"],
        "shares" => &["shares"],
        "fan_speed" => &["fan_speed"],
        "best_difficulty" => &["best_difficulty"],
        "block_height" => &["block_height"],
        "wifi" => &["wifi_ssid", "wifi_password", "wifi_rssi", "wifi_ip"],
        "found_block" => &["found_block"],
        _ => &[],
    }
}

/// The values of `name`, as subscriptions send them.
fn values(name: &str) -> heapless::Vec<(&'static str, String<64>), 4> {
    let s = status::get();
    let mut out = heapless::Vec::new();
    let mut put = |key: &'static str, value: String<64>| {
        let _ = out.push((key, value));
    };
    match name {
        "hashrate" => put("hashrate", text(format_args!("{:.2}", s.hashrate_ghs))),
        "temperature" => {
            // -1 without a reading
            let chip = if s.asic_temp_c.is_nan() {
                -1.0
            } else {
                s.asic_temp_c
            };
            put("chipTemp", text(format_args!("{chip:.6}")));
            put(
                "vrTemp",
                text(format_args!("{:.6}", s.vr_temp_c.unwrap_or(0.0))),
            );
        }
        "power" => put(
            "power",
            text(format_args!("{:.2}", s.power_w.unwrap_or(0.0))),
        ),
        "voltage" => put(
            "voltage",
            text(format_args!("{:.2}", s.vin_v.unwrap_or(0.0) * 1000.0)),
        ),
        "current" => put(
            "current",
            text(format_args!("{:.2}", s.current_a.unwrap_or(0.0) * 1000.0)),
        ),
        "shares" => put(
            "shares",
            text(format_args!("{}/{}", s.accepted, s.rejected)),
        ),
        "fan_speed" => put(
            "fan_speed",
            text(format_args!("{}", s.fan_rpm.unwrap_or(0))),
        ),
        "best_difficulty" => put(
            "best_difficulty",
            text(format_args!("{}", diff_suffix(s.best_difficulty_ever))),
        ),
        "block_height" => put(
            "block_height",
            text(format_args!(
                "{}",
                s.coinbase.as_ref().map_or(0, |c| c.block_height)
            )),
        ),
        "wifi" => {
            let (ssid, password) = settings::with(|set| {
                (
                    String::try_from(set.ssid.as_str()).unwrap_or_default(),
                    String::try_from(set.wifi_pass.as_str()).unwrap_or_default(),
                )
            });
            put("wifi_ssid", ssid);
            put("wifi_password", password);
            let rssi = crate::net::wifi_rssi().map_or(-128, i32::from);
            put("wifi_rssi", text(format_args!("{rssi}")));
            let ip = s.ipv4.map(|c| c.address());
            put(
                "wifi_ip",
                ip.map_or(String::new(), |a| text(format_args!("{a}"))),
            );
        }
        "found_block" => put("found_block", text(format_args!("{}", s.block_found))),
        _ => {}
    }
    out
}

/// Sends the subscribed values that are due and changed, and says when subscriptions time out;
/// without a station connection, says the miner is in access point mode.
async fn updates(tx: &Tx, state: &RefCell<State>) {
    let mut last_ap: Option<Instant> = None;
    loop {
        Timer::after_secs(1).await;
        if !connected() {
            if last_ap.is_none_or(|t| t.elapsed() >= AP_MESSAGE_EVERY) {
                last_ap = Some(Instant::now());
                send(tx, Command::Cmd, "mode", "ap_mode").await;
            }
            continue;
        }
        last_ap = None;
        let (due, expired) = state
            .borrow_mut()
            .subscriptions
            .poll(Instant::now().as_millis());
        for p in expired {
            send(tx, Command::Sta, bap::PARAMETERS[p], "subscription_timeout").await;
        }
        for p in due {
            for (key, value) in values(bap::PARAMETERS[p]) {
                let changed = {
                    let mut s = state.borrow_mut();
                    match s.sent.iter_mut().find(|(k, _)| *k == key) {
                        Some((_, last)) if *last == value => false,
                        Some((_, last)) => {
                            *last = value.clone();
                            true
                        }
                        None => {
                            let _ = s.sent.push((key, value.clone()));
                            true
                        }
                    }
                };
                if changed {
                    send(tx, Command::Res, key, &value).await;
                }
            }
        }
    }
}

async fn request(tx: &Tx, name: &str) {
    let s = status::get();
    match name {
        "systemInfo" => {
            send(tx, Command::Res, "deviceModel", env!("BOARD_NAME")).await;
            send(tx, Command::Res, "asicModel", board::ASIC_MODEL).await;
            let pool = settings::with(|set| {
                set.pools
                    .get(usize::from(set.primary_pool_index))
                    .and_then(|p| miner_core::pool_config::PoolConfig::parse(p))
            });
            if let Some(pool) = pool {
                send(tx, Command::Res, "pool", pool.host()).await;
                let port = text(format_args!("{}", pool.effective_port()));
                send(tx, Command::Res, "poolPort", &port).await;
                send(tx, Command::Res, "poolUser", &pool.user).await;
            }
        }
        "shares" => {
            let shares = text(format_args!("{}/{}", s.accepted, s.rejected));
            send(tx, Command::Res, "shares", &shares).await;
        }
        "block_height" => {
            let height = text(format_args!(
                "{}",
                s.coinbase.as_ref().map_or(0, |c| c.block_height)
            ));
            send(tx, Command::Res, "block_height", &height).await;
        }
        "found_block" => {
            let found = text(format_args!("{}", s.block_found));
            send(tx, Command::Res, "found_block", &found).await;
        }
        "show_new_block" => {
            let show = text(format_args!("{}", u8::from(s.show_new_block)));
            send(tx, Command::Res, "show_new_block", &show).await;
        }
        _ => {}
    }
}

async fn set(tx: &Tx, name: &str, value: Option<&str>) {
    let Some(value) = value else {
        send(tx, Command::Err, name, "missing_parameter").await;
        return;
    };
    if !connected() && name != "ssid" && name != "password" {
        send(tx, Command::Err, name, "ap_mode_limited_settings").await;
        return;
    }
    let number = value.trim().parse::<f32>().ok();
    match name {
        "frequency" => match number.filter(|f| (100.0..=800.0).contains(f)) {
            Some(f) => {
                let _ = settings::update(|s| s.frequency = f).await;
                send(tx, Command::Ack, name, &text(format_args!("{f:.2}"))).await;
            }
            None => send(tx, Command::Err, name, "invalid_range").await,
        },
        "asic_voltage" => match number.filter(|v| (700.0..=1400.0).contains(v)) {
            Some(v) => {
                let mv = v as u16;
                let _ = settings::update(|s| s.core_voltage = mv).await;
                send(tx, Command::Ack, name, &text(format_args!("{mv}"))).await;
            }
            None => send(tx, Command::Err, name, "invalid_range").await,
        },
        "ssid" => {
            let (same, has_password) =
                settings::with(|s| (s.ssid == value, !s.wifi_pass.is_empty()));
            if !same {
                let ssid = alloc::string::String::from(value);
                let _ = settings::update(|s| s.ssid = ssid).await;
            }
            send(tx, Command::Ack, name, value).await;
            if !same && has_password {
                restart(tx).await;
            }
        }
        "password" => {
            if settings::with(|s| s.wifi_pass == value) {
                send(tx, Command::Ack, name, "password_already_set").await;
            } else {
                let password = alloc::string::String::from(value);
                let _ = settings::update(|s| s.wifi_pass = password).await;
                send(tx, Command::Ack, name, "password_set").await;
                restart(tx).await;
            }
        }
        // set without an acknowledgement, as AxeOS does
        "fan_speed" => match number.filter(|f| (0.0..=100.0).contains(f)) {
            Some(f) => {
                let percent = f as u16;
                let _ = settings::update(|s| {
                    s.auto_fan_speed = false;
                    s.manual_fan_speed = percent;
                })
                .await;
            }
            None => send(tx, Command::Err, name, "invalid_range").await,
        },
        "auto_fan" => match value.trim() {
            "0" | "1" => {
                let on = value.trim() == "1";
                let _ = settings::update(|s| s.auto_fan_speed = on).await;
                send(tx, Command::Ack, name, "auto_fan_speed_set").await;
            }
            _ => send(tx, Command::Err, name, "invalid_range").await,
        },
        "found_block" => {
            let found = value.trim().parse::<u32>().unwrap_or(0);
            status::update(|s| s.block_found = found);
            send(tx, Command::Ack, name, value).await;
        }
        "show_new_block" => {
            let show = value.trim().parse::<i32>().unwrap_or(0) != 0;
            status::update(|s| s.show_new_block = show);
            send(tx, Command::Ack, name, value).await;
        }
        _ => send(tx, Command::Err, name, "unsupported_parameter").await,
    }
}

/// Says the miner restarts for its new Wi-Fi settings, then restarts.
async fn restart(tx: &Tx) {
    Timer::after_millis(100).await;
    send(tx, Command::Sta, "status", "restarting").await;
    wlog!(Info, "bap", "Wi-Fi settings changed: restarting");
    Timer::after_secs(1).await;
    esp_hal::system::software_reset();
}
