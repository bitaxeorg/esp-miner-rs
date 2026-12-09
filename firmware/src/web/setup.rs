//! The page of the setup access point: the network settings in a plain form, without scripts.

use alloc::string::String;
use core::fmt::Write;

use miner_core::json::JsonWriter;
use picoserve::{
    extract::{Form, Query},
    response::StatusCode,
};
use serde::Deserialize;

use super::{
    api,
    http::{Esc, Reply},
    patch::HIDDEN_PASSWORD,
};
use crate::{net, settings};

type Text<const N: usize> = heapless::String<N>;

/// The logo, in the page: the access point serves one connection at a time, so the page needs no
/// other request.
const LOGO: &str = include_str!("../../web/logo.svg");

/// The colours of the themes, as the pages have them.
const STYLE: &str = "*{box-sizing:border-box}html{font-size:14px}\
:root{--bg:#070D17;--card:#0B1219;--card-border:#1A2632;--border:#454d59;--text:rgba(255,255,255,.87);--muted:rgba(255,255,255,.6);--input:#52525b}\
.light{--bg:#243447;--card:#1a2632;--card-border:#2f4562;--text:rgba(255,255,255,.9);--muted:rgba(255,255,255,.7)}\
.white{--bg:#f8fafc;--card:#f1f5f9;--card-border:#e2e8f0;--border:#e2e8f0;--text:#0f172a;--muted:#64748b;--input:#cbd5e1}\
body{margin:0;background:var(--bg);color:var(--text);font-family:-apple-system,'Segoe UI',Roboto,sans-serif;line-height:1.3}\
a{color:var(--primary)}\
header{display:flex;align-items:center;gap:1rem;height:5.5rem;padding:0 2rem;background:var(--card);border-bottom:1px solid var(--card-border)}\
.logo{display:block;width:120px;height:54px;color:var(--text)}.logo svg{width:100%;height:100%}\
.host{align-self:flex-end;margin-bottom:.6rem;font-size:.85rem;color:var(--muted)}\
main{max-width:40rem;margin:2rem auto;padding:0 1rem}\
.card{background:var(--card);border:1px solid var(--card-border);border-radius:2px;padding:1.5rem;margin-bottom:1rem}\
h2{font-size:2rem;font-weight:500;margin:0 0 1rem}\
h5{font-size:1.1rem;font-weight:500;margin:.75rem 0 .25rem}\
.field{margin-bottom:1.25rem}.field label{display:block;margin-bottom:.5rem}\
.row{display:flex;gap:.5rem}\
input[type=text],input[type=password]{width:100%;padding:.6rem .75rem;background:var(--card);color:var(--text);border:1px solid var(--input);border-radius:2px;font:inherit}\
input:focus{outline:none;border-color:var(--primary)}\
.check{display:flex;align-items:center;gap:.5rem;margin-bottom:1.25rem}\
.check input{accent-color:var(--primary);width:1.1rem;height:1.1rem;margin:0}\
.btn{display:inline-block;padding:.6rem 1.25rem;border:1px solid var(--primary);border-radius:2px;background:var(--primary);color:#fff;font:inherit;cursor:pointer;text-decoration:none;white-space:nowrap}\
.btn2{background:transparent;border-color:var(--border);color:var(--text)}\
.nets .btn{margin:.25rem .25rem 0 0}\
.muted{color:var(--muted)}\
.msg{padding:.75rem 1rem;border:1px solid;border-radius:2px;margin-bottom:1rem}\
.err{background:#ffcdd2;color:#73000c;border-color:#ef9a9a}\
.ok{background:#c8e6c9;color:#256029;border-color:#a5d6a7}";

/// The theme's class on the page.
fn theme(scheme: &str) -> &'static str {
    match scheme {
        "light" => "light",
        "white" => "white",
        _ => "",
    }
}

/// The page around `content`, in the theme of the settings.
fn page(content: impl FnOnce(&mut String)) -> Reply {
    let (hostname, scheme, color) = settings::with(|s| {
        (
            s.hostname.clone(),
            s.theme_scheme.clone(),
            s.theme_color.clone(),
        )
    });
    let mut out = String::with_capacity(10240);
    let _ = write!(
        out,
        "<!doctype html><html lang='en' class='{}'><head><meta charset='utf-8'>\
         <meta name='viewport' content='width=device-width, initial-scale=1'>\
         <title>{} setup</title><style>{STYLE}:root{{--primary:{}}}</style></head><body>\
         <header><span class='logo'>{LOGO}</span><span class='host'>{}</span></header><main>",
        theme(&scheme),
        Esc(&hostname),
        Esc(&color),
        Esc(&hostname)
    );
    content(&mut out);
    let _ = write!(
        out,
        "<p class='muted'>esp-miner-rs {} &middot; <a href='/recovery'>Recovery</a></p></main></body></html>",
        api::VERSION
    );
    Reply::html(out)
}

/// What the form shows.
struct Values<'a> {
    hostname: &'a str,
    ssid: &'a str,
    /// Whether a password is saved: the field then holds the mask, which keeps it.
    password_saved: bool,
    use_ntp: bool,
}

/// The networks found by a scan, `None` when it failed.
type Scan = Option<heapless::Vec<net::Network, { net::SCAN_MAX }>>;

fn form(out: &mut String, values: &Values, scan: Option<Scan>, error: Option<&str>) {
    out.push_str("<div class='card'><h2>Network Configuration</h2>");
    if let Some(error) = error {
        let _ = write!(out, "<div class='msg err'>{}</div>", Esc(error));
    }
    let _ = write!(
        out,
        "<form id='pick' method='get' action='/'></form>\
         <form method='post' action='/'>\
         <div class='field'><label for='hostname' title='Name of the device on your local network'>Hostname</label>\
         <input type='text' id='hostname' name='hostname' required maxlength='32' value='{}'></div>\
         <div class='field'><label for='ssid'>Wi-Fi SSID</label><div class='row'>\
         <input type='text' id='ssid' name='ssid' required maxlength='32' value='{}'>\
         <a class='btn btn2' href='/?scan=1' title='Scan Wi-Fi'>Scan</a></div>",
        Esc(values.hostname),
        Esc(values.ssid)
    );
    match scan {
        None => {}
        Some(None) => out.push_str("<p class='muted'>Failed to scan Wi-Fi networks.</p>"),
        Some(Some(mut networks)) => {
            networks.sort_unstable_by_key(|n| core::cmp::Reverse(n.rssi));
            out.push_str("<div class='nets'><h5>Select Wi-Fi Network</h5>");
            let mut shown = 0;
            for (i, n) in networks.iter().enumerate() {
                if n.rssi < -80 || networks[..i].iter().any(|m| m.ssid == n.ssid) {
                    continue;
                }
                shown += 1;
                let _ = write!(
                    out,
                    "<button class='btn btn2' form='pick' name='ssid' value='{0}'>{0} <small>{1} dBm</small></button>",
                    Esc(&n.ssid),
                    n.rssi
                );
            }
            if shown == 0 {
                out.push_str("<p class='muted'>No network found.</p>");
            }
            out.push_str("</div>");
        }
    }
    let _ = write!(
        out,
        "</div><div class='field'><label for='pass'>Wi-Fi Password</label>\
         <input type='password' id='pass' name='wifiPass' maxlength='63' placeholder='Enter Wi-Fi password' value='{}'></div>\
         <label class='check' title='Your device will sync with a DHCP-provided NTP server, or the nearest if not provided'>\
         <input type='checkbox' name='useNTP' value='true'{}>Enable Time Sync</label>\
         <button class='btn' type='submit'>Save</button></form>\
         <p class='muted'>Saving restarts the device, which then joins the network.</p></div>",
        if values.password_saved {
            HIDDEN_PASSWORD
        } else {
            ""
        },
        if values.use_ntp { " checked" } else { "" }
    );
}

#[derive(Deserialize)]
pub struct SetupQuery {
    /// Scan the networks.
    scan: Option<Text<8>>,
    /// The network picked from a scan.
    ssid: Option<Text<32>>,
}

/// `GET /`: the form, with the networks around when asked.
pub async fn show(Query(q): Query<SetupQuery>) -> Reply {
    let set = settings::get();
    let scan = match q.scan {
        Some(_) => Some(net::scan().await),
        None => None,
    };
    let values = Values {
        hostname: &set.hostname,
        ssid: q.ssid.as_deref().unwrap_or(&set.ssid),
        password_saved: !set.wifi_pass.is_empty(),
        use_ntp: set.use_ntp,
    };
    page(|out| form(out, &values, scan, None))
}

#[derive(Deserialize)]
pub struct SetupForm {
    hostname: Option<Text<40>>,
    ssid: Option<Text<32>>,
    #[serde(rename = "wifiPass")]
    wifi_pass: Option<Text<64>>,
    #[serde(rename = "useNTP")]
    use_ntp: Option<bool>,
}

/// `POST /`: saves the network settings and restarts, or shows the form again with what is wrong.
pub async fn save(Form(f): Form<SetupForm>) -> Reply {
    let hostname = f.hostname.as_deref().unwrap_or_default();
    let ssid = f.ssid.as_deref().unwrap_or_default();
    let use_ntp = f.use_ntp.unwrap_or(false);
    let mut body = String::new();
    {
        let mut j = JsonWriter::new(&mut body);
        j.begin_object()
            .field_str("hostname", hostname)
            .field_str("ssid", ssid);
        if let Some(p) = &f.wifi_pass {
            j.field_str("wifiPass", p);
        }
        j.field_bool("useNTP", use_ntp);
        j.end_object();
        let _ = j.finish();
    }
    match api::apply_settings(&body).await {
        Ok(_) => {
            api::restart_soon();
            let host = settings::with(|s| s.hostname.clone());
            page(|out| {
                let _ = write!(
                    out,
                    "<div class='card'><h2>Network Configuration</h2>\
                     <div class='msg ok'>Saved network settings.</div>\
                     <p>The device restarts now and joins <b>{}</b>. Connect back to that network: \
                     the device will answer at <a href='http://{2}.local/'>http://{2}.local/</a>.</p>\
                     <p class='muted'>If it cannot join it, its access point <b>{}</b> comes back.</p></div>",
                    Esc(ssid),
                    Esc(&net::ap_ssid()),
                    Esc(&host)
                );
            })
        }
        Err(()) => {
            let set = settings::get();
            let values = Values {
                hostname,
                ssid,
                password_saved: !set.wifi_pass.is_empty(),
                use_ntp,
            };
            page(|out| {
                form(
                    out,
                    &values,
                    None,
                    Some("Invalid settings: the hostname takes 1 to 32 characters, the SSID 1 to 32, the password at most 63."),
                )
            })
            .with_status(StatusCode::BAD_REQUEST)
        }
    }
}

/// A redirect to the setup page, by the access point's address: the pages an operating system
/// asks for to detect a captive portal come under other names.
pub fn to_setup() -> Reply {
    let mut location: Text<24> = Text::new();
    let _ = write!(location, "http://{}/", net::AP_ADDRESS);
    Reply::redirect(&location)
}
