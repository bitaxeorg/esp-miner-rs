//! The pages of the web interface, rendered on the device and refreshed with htmx.

use alloc::string::String;
use core::fmt::Write;

use embassy_time::Instant;
use miner_core::{
    json::JsonWriter,
    pool_config::PoolConfig,
    units::{date_ago, diff_suffix, hash_suffix},
};
use picoserve::{
    extract::{Form, Query},
    response::StatusCode,
};
use serde::Deserialize;

use super::{
    api,
    http::{Esc, Reply},
    patch::{DISPLAYS, HIDDEN_PASSWORD},
};
use crate::{
    board, net, ota,
    settings::{self, Settings, MAX_POOLS},
    stats,
    status::{self, Status},
};

type Text<const N: usize> = heapless::String<N>;

/// Address paying the factory default pool user.
const FACTORY_ADDRESS: &str = "bc1qnp980s5fpp8l94p5cvttmtdqy8rvrq74qly2yrfmzkdsntqzlc5qkc4rkq";
const RESTART_NEEDED: &str =
    "You must restart this device after saving for changes to take effect.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Scoreboard,
    Swarm,
    Logs,
    System,
    Pool,
    Network,
    Theme,
    Settings,
    Update,
}

/// Icons: 24 × 24 strokes.
mod icon {
    pub const HOME: &str =
        "<path d='M3 11l9-8 9 8'/><path d='M5 10v10h14V10'/><path d='M10 20v-6h4v6'/>";
    pub const TROPHY: &str = "<path d='M7 4h10v5a5 5 0 0 1-10 0z'/><path d='M7 6H4a3 3 0 0 0 3 4M17 6h3a3 3 0 0 1-3 4'/><path d='M12 14v4M8 21h8M9 18h6'/>";
    pub const SITEMAP: &str = "<rect x='9' y='3' width='6' height='5'/><rect x='3' y='16' width='6' height='5'/><rect x='15' y='16' width='6' height='5'/><path d='M12 8v4M6 16v-4h12v4'/>";
    pub const LIST: &str = "<path d='M9 6h12M9 12h12M9 18h12'/><circle cx='4' cy='6' r='1'/><circle cx='4' cy='12' r='1'/><circle cx='4' cy='18' r='1'/>";
    pub const PULSE: &str = "<path d='M2 12h4l3-8 4 16 3-8h6'/>";
    pub const SERVER: &str = "<rect x='3' y='4' width='18' height='7' rx='1'/><rect x='3' y='13' width='18' height='7' rx='1'/><path d='M7 7.5h.01M7 16.5h.01'/>";
    pub const WIFI: &str = "<path d='M2 9a15 15 0 0 1 20 0'/><path d='M5 12.5a10 10 0 0 1 14 0'/><path d='M8.5 16a5 5 0 0 1 7 0'/><circle cx='12' cy='19.5' r='.8'/>";
    pub const PALETTE: &str = "<path d='M12 3a9 9 0 1 0 0 18c1.5 0 2-1 2-2s-1-1.5-1-2.5S14 15 15 15h2a4 4 0 0 0 4-4c0-4.4-4-8-9-8z'/><circle cx='7.5' cy='11' r='1'/><circle cx='10' cy='7' r='1'/><circle cx='15' cy='7.5' r='1'/>";
    pub const COG: &str = "<circle cx='12' cy='12' r='3'/><path d='M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1L7 17M17 7l2.1-2.1'/>";
    pub const SYNC: &str =
        "<path d='M20 7a9 9 0 0 0-15.5 1M4 17a9 9 0 0 0 15.5-1'/><path d='M20 3v4h-4M4 21v-4h4'/>";
    pub const BITCOIN: &str = "<circle cx='12' cy='12' r='10'/><path d='M9 7h4a2.5 2.5 0 0 1 0 5H9zM9 12h5a2.5 2.5 0 0 1 0 5H9zM9 7v10M11 5v2M11 17v2'/>";
    pub const BARS: &str = "<path d='M3 6h18M3 12h18M3 18h18'/>";
    pub const PAUSE: &str = "<circle cx='12' cy='12' r='10'/><path d='M10 8v8M14 8v8'/>";
    pub const PLAY: &str = "<circle cx='12' cy='12' r='10'/><path d='M10 8l6 4-6 4z'/>";
    pub const REFRESH: &str = "<path d='M21 12a9 9 0 1 1-3-6.7L21 8'/><path d='M21 3v5h-5'/>";
    pub const TRASH: &str = "<path d='M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3'/>";
    pub const SEARCH: &str = "<circle cx='11' cy='11' r='7'/><path d='M21 21l-5-5'/>";
    pub const X: &str = "<path d='M6 6l12 12M18 6L6 18'/>";
    pub const EYE: &str =
        "<path d='M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z'/><circle cx='12' cy='12' r='3'/>";
    pub const EYE_OFF: &str = "<path d='M2 12s4-7 10-7c2 0 3.8.8 5.3 1.8M22 12s-4 7-10 7c-2 0-3.8-.8-5.3-1.8'/><path d='M3 3l18 18'/>";
    pub const GRID: &str = "<rect x='3' y='3' width='8' height='8'/><rect x='13' y='3' width='8' height='8'/><rect x='3' y='13' width='8' height='8'/><rect x='13' y='13' width='8' height='8'/>";
    pub const SAVE: &str = "<path d='M5 3h11l5 5v13H3V3z'/><path d='M7 3v6h8V3M7 21v-7h10v7'/>";
    pub const REPLAY: &str = "<path d='M3 12a9 9 0 1 0 3-6.7L3 8'/><path d='M3 3v5h5'/>";
    pub const MAXIMIZE: &str = "<path d='M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5'/>";
    pub const LIST_CHECK: &str =
        "<path d='M11 6h10M11 12h10M11 18h10'/><path d='M3 6l2 2 3-3M3 12l2 2 3-3M3 18l2 2 3-3'/>";
    pub const EXTERNAL: &str = "<path d='M14 4h6v6M20 4l-9 9'/><path d='M18 14v6H4V6h6'/>";
}

fn svg(out: &mut String, paths: &str) {
    let _ = write!(out, "<svg class='icon' viewBox='0 0 24 24'>{paths}</svg>");
}

/// The menu: label, path, icon, page; `None` for a separator.
const MENU: [Option<(&str, &str, &str, Page)>; 12] = [
    Some(("Dashboard", "/", icon::HOME, Page::Home)),
    Some(("Scoreboard", "/scoreboard", icon::TROPHY, Page::Scoreboard)),
    Some(("Swarm", "/swarm", icon::SITEMAP, Page::Swarm)),
    Some(("Logs", "/logs", icon::LIST, Page::Logs)),
    Some(("System", "/system", icon::PULSE, Page::System)),
    None,
    Some(("Pool", "/pool", icon::SERVER, Page::Pool)),
    Some(("Network", "/network", icon::WIFI, Page::Network)),
    Some(("Theme", "/design", icon::PALETTE, Page::Theme)),
    Some(("Settings", "/settings", icon::COG, Page::Settings)),
    Some(("Update", "/update", icon::SYNC, Page::Update)),
    None,
];

fn theme_class(scheme: &str) -> &'static str {
    match scheme {
        "light" => "theme-light dark-mode",
        "white" => "theme-white",
        _ => "theme-dark dark-mode",
    }
}

/// A whole page: head, top bar, menu, then `content`.
/// The version of the web assets, in their addresses: a new one is loaded at once.
const ASSETS: &str = env!("WEB_ASSETS_VERSION");

/// Hides the sensitive data (addresses, network names) unless the viewer chose to show them,
/// before the page is drawn.
const SENSITIVE_SCRIPT: &str = "try{if(localStorage.getItem('SENSITIVE_DATA_HIDDEN')!=='false')\
     document.body.classList.add('sensitive-data-hidden')}catch(e){document.body.classList.add('sensitive-data-hidden')}\
     try{if(localStorage.getItem('DASHBOARD_WIDE_VIEW')==='true')document.body.classList.add('wide-view')}catch(e){}";

fn layout(page: Page, title: &str, content: impl FnOnce(&mut String)) -> Reply {
    let (hostname, scheme, color) = settings::with(|s| {
        (
            s.hostname.clone(),
            s.theme_scheme.clone(),
            s.theme_color.clone(),
        )
    });
    let mut out = String::with_capacity(8192);
    let _ = write!(
        out,
        "<!doctype html><html lang='en' class='{}'><head><meta charset='utf-8'>\
         <meta name='viewport' content='width=device-width, initial-scale=1'>\
         <title>{}</title><link rel='stylesheet' href='/style.css?v={ASSETS}'>\
         <style>:root{{--color-primary:{}}}</style>\
         <script src='/htmx.min.js?v={ASSETS}' defer></script><script src='/app.js?v={ASSETS}' defer></script>\
         </head><body><script>{SENSITIVE_SCRIPT}</script>\
         <div class='layout-topbar'><a href='/' class='logo' aria-label='AxeOS'></a>",
        theme_class(&scheme),
        Esc(title),
        Esc(&color),
    );
    out.push_str("<button class='icon-button primary' onclick='toggleMenu()' aria-label='Menu'>");
    svg(&mut out, icon::BARS);
    out.push_str("</button>");
    let _ = write!(
        out,
        "<span class='hostname' title='Hostname'>{}</span>",
        Esc(&hostname)
    );
    let _ = write!(
        out,
        "<button class='icon-button sensitive-toggle' onclick='toggleSensitiveData()' \
         title='Show or hide sensitive data' aria-label='Sensitive data'>\
         <svg class='icon eye-open' viewBox='0 0 24 24'>{}</svg>\
         <svg class='icon eye-closed' viewBox='0 0 24 24'>{}</svg></button>",
        icon::EYE,
        icon::EYE_OFF
    );
    if page == Page::Home {
        out.push_str(
            "<div class='dashboard-edit'><span class='edit-only'>\
             <button class='icon-button' onclick='dashboardWidgets()' title='Widgets'>",
        );
        svg(&mut out, icon::LIST_CHECK);
        out.push_str(
            "</button><button class='icon-button' onclick='dashboardWide()' title='Wide View'>",
        );
        svg(&mut out, icon::MAXIMIZE);
        out.push_str(
            "</button><button class='icon-button' onclick='dashboardReset()' title='Reset Layout'>",
        );
        svg(&mut out, icon::REPLAY);
        let _ = write!(
            out,
            "</button></span><button class='icon-button' onclick='dashboardEdit()' id='dashboard-edit' title='Edit Layout'>\
             <svg class='icon view-only' viewBox='0 0 24 24'>{}</svg>\
             <svg class='icon edit-only' viewBox='0 0 24 24'>{}</svg></button></div>",
            icon::GRID,
            icon::SAVE
        );
    }
    out.push_str(
        "<div class='topbar-right' hx-get='/fragment/top' hx-trigger='every 5s' hx-swap='innerHTML'>",
    );
    top_icons(&mut out);
    out.push_str("</div>");
    out.push_str("</div>");
    out.push_str("<nav class='layout-sidebar'>");
    for item in MENU {
        match item {
            Some((label, href, paths, p)) => {
                let _ = write!(
                    out,
                    "<a href='{href}'{}>",
                    if p == page { " class='active'" } else { "" }
                );
                svg(&mut out, paths);
                let _ = write!(out, "{label}</a>");
            }
            None => out.push_str("<hr>"),
        }
    }
    out.push_str("<a href='https://bitcoin.org/bitcoin.pdf' target='_blank'>");
    svg(&mut out, icon::BITCOIN);
    out.push_str("Whitepaper</a></nav>");
    out.push_str("<main class='layout-main'>");
    content(&mut out);
    out.push_str("</main><div id='toasts'></div></body></html>");
    Reply::html(out)
}

/// The icons of the top bar: Wi-Fi strength, pause or resume, restart.
fn top_icons(out: &mut String) {
    let paused = status::with(|s| s.mining_paused);
    let rssi = net::wifi_rssi();
    let bars = match rssi {
        Some(r) if r > -50 => 4,
        Some(r) if r > -60 => 3,
        Some(r) if r > -70 => 2,
        Some(_) => 1,
        None => 0,
    };
    let _ = write!(
        out,
        "<a class='icon-button' href='/network' title='Wi-Fi RSSI: {} dBm' style='opacity:{}'>",
        rssi.unwrap_or(0),
        if bars == 0 { "0.4" } else { "1" }
    );
    svg(out, icon::WIFI);
    let _ = write!(out, "<small>{bars}</small></a>");
    if paused {
        out.push_str("<button class='icon-button' title='Resume Mining' hx-post='/api/system/resume' hx-swap='none'>");
        svg(out, icon::PLAY);
    } else {
        out.push_str("<button class='icon-button' title='Pause Mining' hx-post='/api/system/pause' hx-swap='none'>");
        svg(out, icon::PAUSE);
    }
    out.push_str("</button><button class='icon-button' title='Restart' hx-post='/api/system/restart' hx-swap='none' hx-confirm='Are you sure you want to restart the device?'>");
    svg(out, icon::REFRESH);
    out.push_str("</button>");
}

pub async fn top_live() -> Reply {
    let mut out = String::new();
    top_icons(&mut out);
    Reply::html(out)
}

fn efficiency(s: &Status, hashrate: f32) -> Option<f32> {
    let power = s.power_w?;
    (hashrate > 0.0 && power > 0.0).then(|| power / (hashrate / 1000.0))
}

fn bar(out: &mut String, fraction: f32) {
    let pct = (fraction * 100.0).clamp(0.0, 100.0);
    let _ = write!(
        out,
        "<div class='bar'><span style='width:{pct:.1}%'></span></div>"
    );
}

fn bar_with_marker(out: &mut String, fraction: f32, marker: f32, label: &str) {
    let pct = (fraction * 100.0).clamp(0.0, 100.0);
    let m = (marker * 100.0).clamp(0.0, 100.0);
    let _ = write!(
        out,
        "<div class='bar'><span style='width:{pct:.1}%'></span><i class='marker' style='left:{m:.1}%'></i></div>\
         <div class='marker-label'>{}</div>",
        Esc(label)
    );
}

pub async fn home() -> Reply {
    layout(Page::Home, "AxeOS", |out| {
        out.push_str(
            "<div class='dashboard' id='dashboard'>\
             <div class='contents' id='home-live' hx-get='/fragment/home' \
             hx-trigger='load, every 2s [!window.dashboardEditing]' hx-swap='innerHTML'></div>\
             <div class='card chart' id='chart' data-widget='chart'><div class='card-title'>Chart</div>\
             <div class='chart-units'><label>Left axis <select id='chart-y1' class='input-text'></select></label>\
             <label>Right axis <select id='chart-y2' class='input-text'></select></label></div>\
             <svg id='chart-svg' viewBox='0 0 1000 300' preserveAspectRatio='none'></svg>\
             <div id='chart-legend' class='chart-legend'></div><div id='chart-tip' class='chart-tip hidden'></div></div></div>\
             <div id='widgets-panel' class='modal hidden'><div class='card'><h3>Widgets</h3>\
             <div id='widgets-list'></div><div class='buttons'>\
             <button class='btn' type='button' onclick='dashboardWidgetsClose()'>Close</button></div></div></div>",
        );
    })
}

/// The dashboard cards, refreshed every 2 s.
pub async fn home_live() -> Reply {
    let s = status::get();
    let set = settings::get();
    let mut out = String::with_capacity(8192);
    let temps = [s.chip_temps_c[0], s.chip_temps_c[1]];
    let temp1 = if temps[0].is_nan() { 0.0 } else { temps[0] };
    let temp2 = if temps[1].is_nan() { 0.0 } else { temps[1] };
    let power = s.power_w.unwrap_or(0.0);
    let best_ever = s.best_difficulty_ever.max(set.best_diff as f64);

    // the browser title
    let mut title = Text::<128>::new();
    let _ = write!(
        title,
        "AxeOS • {} • {} • {temp1:.1}",
        set.hostname,
        hash_suffix(s.hashrate_ghs.into())
    );
    if temp2 > 0.0 {
        let _ = write!(title, "/{temp2:.1}");
    }
    let _ = write!(title, " °C • {power:.1} W • {}", diff_suffix(best_ever));
    if s.show_new_block {
        title.clear();
        let _ = title.push_str("AxeOS • Block found 🎉");
    }
    let _ = write!(out, "<title>{}</title>", Esc(&title));

    // messages
    if s.mining_paused {
        out.push_str("<div class='message warn'>Mining is paused</div>");
    }
    if set.overheat_mode || s.overheat {
        out.push_str("<div class='message error'>Device has overheated - See settings</div>");
    }
    if board::FREQUENCY_OPTIONS
        .iter()
        .min()
        .is_some_and(|&min| set.frequency < f32::from(min))
    {
        out.push_str("<div class='message warn'>Device frequency is set low - See settings</div>");
    }
    if s.using_fallback {
        let primary = set
            .pools
            .get(usize::from(set.primary_pool_index))
            .and_then(|p| PoolConfig::parse(p));
        if let Some(p) = primary {
            let _ = write!(
                out,
                "<div class='message warn'>Primary pool ({}:{}): {} - mining on fallback pool.</div>",
                Esc(p.host()),
                p.effective_port(),
                Esc(if s.primary_pool_error.is_empty() { "Pool unreachable" } else { &s.primary_pool_error })
            );
        }
    }
    if let Some(c) = s.coinbase.as_ref().filter(|c| !c.outputs.is_empty()) {
        let index = if s.using_fallback {
            set.secondary_pool_index
        } else {
            set.primary_pool_index
        };
        let warn = set
            .pools
            .get(usize::from(index))
            .and_then(|p| PoolConfig::parse(p))
            .is_none_or(|p| p.share_warning);
        if warn {
            if let Some(share) = c.user_share_percent().filter(|&p| p > 0.0 && p < 95.0) {
                let _ = write!(
                    out,
                    "<div class='message warn'>Your share of the mining reward is only {share:.1}%</div>"
                );
            }
            if c.payout == miner_core::coinbase::PayoutStatus::NotFound {
                out.push_str(
                    "<div class='message warn'>You don't have a share in the mining reward</div>",
                );
            }
        }
    }
    if s.show_new_block {
        let mut blocks = Text::<16>::new();
        if s.block_found == 1 {
            let _ = blocks.push_str("a block");
        } else {
            let _ = write!(blocks, "{} blocks", s.block_found);
        }
        let _ = write!(
            out,
            "<div class='message success block-found'><span>Today is your lucky day! Your device has found {} 🎉</span>\
             <button class='icon-button' title='Dismiss' hx-post='/api/system/blockFound/dismiss' hx-swap='none'>",
            blocks
        );
        svg(&mut out, icon::X);
        out.push_str("</button></div>");
    }

    // hashrate, efficiency, shares, best difficulty: the dashboard's widgets
    let _ = write!(
        out,
        "<div class='card' data-widget='hashrate'><div class='card-title'>Hashrate</div><div class='big'>{}</div>\
         <table class='rows'><tr><td title='Invalid nonces among those returned'>Error</td><td>{:.2} %</td></tr>",
        hash_suffix(s.hashrate_ghs.into()),
        s.error_percentage
    );
    if s.expected_hashrate_ghs > 0.0 {
        let _ = write!(
            out,
            "<tr><td>Expected</td><td>{}</td></tr>",
            hash_suffix(s.expected_hashrate_ghs.into())
        );
    }
    let _ = write!(
        out,
        "</table><div class='averages'><div><div class='muted'>1m</div><div class='primary-text'>{}</div></div>\
         <div><div class='muted'>10m</div><div class='primary-text'>{}</div></div>\
         <div><div class='muted'>1h</div><div class='primary-text'>{}</div></div></div></div>",
        hash_suffix(s.hashrate_1m.into()),
        hash_suffix(s.hashrate_10m.into()),
        hash_suffix(s.hashrate_1h.into())
    );
    let fmt_eff = |v: Option<f32>| {
        let mut t = Text::<16>::new();
        let _ = write!(t, "{:.2}", v.unwrap_or(0.0));
        t
    };
    let _ = write!(
        out,
        "<div class='card' data-widget='efficiency'><div class='card-title'>Efficiency</div><div class='big'>{} <small class='muted'>J/Th</small></div>\
         <table class='rows'><tr><td>Expected</td><td>{} J/Th</td></tr><tr><td>Average</td><td>{} J/Th</td></tr></table></div>",
        fmt_eff(efficiency(&s, s.hashrate_ghs)),
        fmt_eff(efficiency(&s, s.expected_hashrate_ghs)),
        fmt_eff(efficiency(&s, s.hashrate_1m))
    );
    let pending = s.submitted.saturating_sub(s.accepted + s.rejected);
    let _ = write!(
        out,
        "<div class='card' data-widget='shares'><div class='card-title'>Shares</div><div class='big'>{}</div>",
        s.accepted
    );
    if pending > 0 {
        let _ = write!(out, "<div class='yellow'>{pending} pending</div>");
    }
    let _ = write!(
        out,
        "<div><span class='red'>{}</span> rejected</div></div>",
        s.rejected
    );
    let _ = write!(
        out,
        "<div class='card' data-widget='best'><div class='card-title'>Best Difficulty</div>\
         <div class='big' title='{}'>{} <small class='muted'>all-time best</small></div>\
         <div title='{}'>{} <span class='muted'>session best</span></div></div>",
        best_ever as u64,
        diff_suffix(best_ever),
        s.best_difficulty as u64,
        diff_suffix(s.best_difficulty)
    );

    // power, heat, fan
    out.push_str("<div class='card' data-widget='power'><div class='card-title'>Power</div>");
    let nominal = f32::from(board::nominal_voltage_v());
    let vin = s.vin_v.unwrap_or(0.0);
    let _ = write!(out, "<div class='meter'><div class='meter-head'><span>Power</span><span>{power:.1} W</span></div>");
    bar(&mut out, power / f32::from(board::MAX_POWER_W));
    let _ = write!(out, "</div><div class='meter'><div class='meter-head'><span>Input Voltage</span><span>{vin:.1} V</span></div>");
    let mut marker = Text::<16>::new();
    let _ = write!(marker, "{nominal} V");
    bar_with_marker(
        &mut out,
        vin / (nominal + 0.5),
        nominal / (nominal + 0.5),
        &marker,
    );
    if vin > 0.0 && vin < nominal * 0.949 {
        out.push_str("<div class='danger-text'>Danger: Low Voltage</div>");
    }
    let max_freq = s.actual_frequency_mhz.max(800.0);
    let _ = write!(
        out,
        "</div><div class='meter'><div class='meter-head'><span>ASIC Frequency</span><span>{} MHz</span></div>",
        s.actual_frequency_mhz
    );
    bar(&mut out, s.actual_frequency_mhz / max_freq);
    let vcore = s.vcore_v.unwrap_or(0.0);
    let _ = write!(
        out,
        "</div><div class='meter'><div class='meter-head'><span>Measured ASIC Voltage</span><span>{vcore:.2} V</span></div>"
    );
    bar(&mut out, vcore / 1.8);
    out.push_str(
        "</div></div><div class='card' data-widget='heat'><div class='card-title'>Heat</div>",
    );
    let max_temp = 75f32.max(temp1).max(temp2).max(f32::from(set.temp_target));
    let label1 = if temp2 > 0.0 {
        "ASIC Temperature 1"
    } else {
        "ASIC Temperature"
    };
    let temp_text = |t: f32| {
        let mut x = Text::<16>::new();
        if t > 0.0 {
            let _ = write!(x, "{t:.1} °C");
        } else {
            let _ = x.push_str("--");
        }
        x
    };
    let _ = write!(
        out,
        "<div class='meter'><div class='meter-head'><span>{label1}</span><span>{}</span></div>",
        temp_text(temp1)
    );
    let mut target = Text::<16>::new();
    let _ = write!(target, "{} °C", set.temp_target);
    if set.auto_fan_speed && temp2 <= 0.0 {
        bar_with_marker(
            &mut out,
            temp1 / max_temp,
            f32::from(set.temp_target) / max_temp,
            &target,
        );
    } else {
        bar(&mut out, temp1 / max_temp);
    }
    if temp1 >= 70.0 {
        out.push_str("<div class='danger-text'>Danger: High Temperature</div>");
    }
    out.push_str("</div>");
    if temp2 > 0.0 {
        let _ = write!(out, "<div class='meter'><div class='meter-head'><span>ASIC Temperature 2</span><span>{}</span></div>", temp_text(temp2));
        if set.auto_fan_speed {
            bar_with_marker(
                &mut out,
                temp2 / max_temp,
                f32::from(set.temp_target) / max_temp,
                &target,
            );
        } else {
            bar(&mut out, temp2 / max_temp);
        }
        if temp2 >= 70.0 {
            out.push_str("<div class='danger-text'>Danger: High Temperature</div>");
        }
        out.push_str("</div>");
    }
    if let Some(vr) = s.vr_temp_c.filter(|t| *t > 0.0) {
        let _ = write!(out, "<div class='meter'><div class='meter-head'><span>Voltage Regulator Temperature</span><span>{vr:.1} °C</span></div>");
        bar(&mut out, vr / 120.0);
        if vr >= 105.0 {
            out.push_str("<div class='danger-text'>Danger: High Temperature</div>");
        }
        out.push_str("</div>");
    }
    let _ = write!(
        out,
        "</div><div class='card' data-widget='fan'><div class='card-title'>Fan Speed</div>\
         <div class='meter' title='{} RPM'><div class='meter-head'><span>Fan Speed</span><span>{:.1} %</span></div>",
        s.fan_rpm.unwrap_or(0),
        s.fan_percent
    );
    bar(&mut out, s.fan_percent / 100.0);
    let _ = write!(
        out,
        "</div><table class='rows'><tr><td>RPM</td><td>{}</td></tr></table></div>",
        s.fan_rpm.unwrap_or(0)
    );

    // pool, block header, misc
    if !s.pool_user.is_empty() {
        out.push_str("<div class='card' data-widget='pool'><div class='card-title'>Pool");
        if let Some(link) = miner_core::web::pool_quick_link(&s.pool_url, &s.pool_user) {
            let _ = write!(
                out,
                "<a href='{}' target='_blank' rel='noopener noreferrer' title='Open pool dashboard'>",
                Esc(&link)
            );
            svg(&mut out, icon::EXTERNAL);
            out.push_str("</a>");
        }
        let _ = write!(
            out,
            "</div>\
             <form hx-post='/pool/fallback' hx-trigger='change' hx-swap='none'><select name='useFallbackStratum'>\
             <option value='0'{}>Primary</option><option value='1'{}>Fallback</option></select></form>\
             <table class='rows'><tr><td>URL</td><td title='{}'>{}:{}</td></tr>\
             <tr><td>User</td><td class='mono'><span sensitive-data>{}</span></td></tr>",
            if set.use_fallback_stratum { "" } else { " selected" },
            if set.use_fallback_stratum { " selected" } else { "" },
            if s.pool_connected { "Connected" } else { "Not Connected" },
            Esc(&s.pool_url),
            s.pool_port,
            Esc(&s.pool_user)
        );
        match s.response_time_ms {
            Some(ms) => {
                let _ = write!(out, "<tr><td title='Time it takes for the pool to respond to a share'>Time</td><td>{ms:.1} ms</td></tr>");
            }
            None => out.push_str("<tr><td title='Time it takes for the pool to respond to a share'>Time</td><td>--</td></tr>"),
        }
        if s.pool_difficulty > 0.0 {
            let _ = write!(
                out,
                "<tr><td>Difficulty</td><td>{}</td></tr>",
                s.pool_difficulty as u64
            );
        } else {
            out.push_str("<tr><td>Difficulty</td><td>--</td></tr>");
        }
        let active = if s.using_fallback {
            set.secondary_pool_index
        } else {
            set.primary_pool_index
        };
        let mode = set
            .pools
            .get(usize::from(active))
            .and_then(|p| PoolConfig::parse(p))
            .map_or("--", |p| p.mode());
        let _ = write!(out, "<tr><td>Mode</td><td>{mode}</td></tr></table></div>");
    }
    out.push_str(
        "<div class='card' data-widget='header'><div class='card-title'>Block Header</div><table class='rows'>",
    );
    match &s.coinbase {
        Some(c) => {
            let _ = write!(out, "<tr><td>Height</td><td>{}</td></tr>", c.block_height);
        }
        None => out.push_str("<tr><td>Height</td><td>--</td></tr>"),
    }
    let _ = write!(
        out,
        "<tr><td>Difficulty</td><td title='{}'>{}</td></tr>",
        s.network_difficulty as u64,
        diff_suffix(s.network_difficulty)
    );
    let _ = write!(
        out,
        "<tr><td>Scriptsig</td><td class='mono'>{}</td></tr>",
        Esc(s.coinbase.as_ref().map_or("--", |c| c.scriptsig.as_str()))
    );
    if let Some(c) = s.coinbase.as_ref().filter(|c| !c.outputs.is_empty()) {
        coinbase_outputs(&mut out, c);
    }
    out.push_str("</table></div>");
    let uptime = Instant::now().as_secs();
    let _ = write!(
        out,
        "<div class='card' data-widget='misc'><div class='card-title'>Misc</div><table class='rows'>\
         <tr><td>Uptime</td><td>{}</td></tr><tr><td>Total Uptime</td><td>{}</td></tr>",
        date_ago(uptime, 2, false),
        date_ago(crate::system::total_uptime(), 2, false)
    );
    let total_hashes = crate::system::total_hashes(s.total_hashes);
    if total_hashes > 0.0 {
        let log2 = log2(total_hashes);
        let _ = write!(
            out,
            "<tr><td>Hashes</td><td title='{total_hashes:.0} total hashes'>2<sup>{log2:.6}</sup></td></tr>"
        );
    }
    out.push_str("</table></div>");
    hashrate_registers(&mut out, &s);
    Reply::html(out)
}

/// The Hashrate Registers card: a cell per hash domain of each chip, its hashrate from the hash
/// counters, as AxeOS's. The browser keeps each domain's last samples and draws them over a line
/// at the domain's nominal rate (the card's `data-at` tells a new sample from a redraw).
fn hashrate_registers(out: &mut String, s: &Status) {
    let domains = s
        .chip_hashrates
        .iter()
        .map(|c| c.domains.len())
        .max()
        .unwrap_or(0);
    if domains == 0 {
        return;
    }
    let chips = s.chip_hashrates.len();
    let nominal = s.expected_hashrate_ghs / chips as f32 / domains as f32;
    let _ = write!(
        out,
        "<div class='card' data-widget='registers'><div class='card-title'>Hashrate Registers</div>\
         <div class='sparklines' data-at='{}' data-nominal='{nominal:.3}'>",
        s.chip_hashrates_at_ms
    );
    for (i, chip) in s.chip_hashrates.iter().enumerate() {
        out.push_str("<div class='sparkline-row'>");
        for (d, &domain) in chip.domains.iter().enumerate() {
            let pct = if nominal > 0.0 {
                domain / nominal * 100.0
            } else {
                0.0
            };
            let mut title = Text::<96>::new();
            if chips > 1 {
                let _ = write!(title, "ASIC {} • ", i + 1);
            }
            let _ = write!(
                title,
                "Domain {}&#10;{} ({pct:.0}% target)",
                d + 1,
                hash_suffix(domain.into())
            );
            // the domain's supply tier, where the chip reads one per domain
            let tier = (chip.tiers.len() == chip.domains.len())
                .then(|| chip.tiers[d])
                .filter(|mv| mv.is_finite());
            if let Some(mv) = tier {
                let _ = write!(title, "&#10;Supply tier: {mv:.1} mV");
            }
            if chip.error_count > 0 {
                let _ = write!(title, "&#10;Errors: {}", chip.error_count);
            }
            let _ = write!(
                out,
                "<div class='sparkline-cell' data-asic='{i}' data-domain='{d}' data-value='{domain:.3}' title='{title}'>\
                 <span class='sparkline-value'>{}</span>",
                hash_suffix(domain.into())
            );
            if let Some(mv) = tier {
                let _ = write!(out, "<span class='sparkline-tier'>{mv:.1} mV</span>");
            }
            out.push_str("<svg class='sparkline-svg' preserveAspectRatio='none'></svg></div>");
        }
        out.push_str("</div>");
    }
    out.push_str("</div></div>");
}

fn log2(x: f64) -> f64 {
    let bits = x.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i64 - 1023;
    let m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
    let t = (m - 1.0) / (m + 1.0);
    let (mut term, mut sum, mut k) = (t, 0.0, 1.0);
    for _ in 0..12 {
        sum += term / k;
        term *= t * t;
        k += 2.0;
    }
    exponent as f64 + 2.0 * sum / core::f64::consts::LN_2
}

/// The hashrate and temperature chart, from the statistics.
pub async fn scoreboard() -> Reply {
    layout(Page::Scoreboard, "AxeOS Scoreboard", |out| {
        out.push_str(
            "<div class='card'><h2>Scoreboard</h2>\
             <div hx-get='/fragment/scoreboard' hx-trigger='load, every 5s' hx-swap='innerHTML'></div></div>",
        );
    })
}

pub async fn scoreboard_live() -> Reply {
    let mut out = String::with_capacity(4096);
    out.push_str(
        "<table class='data'><tr><th>Rank</th><th>Difficulty</th><th>Job ID</th><th>ExtraNonce2</th>\
         <th>Time</th><th>Nonce</th><th>Version Bits</th></tr>",
    );
    stats::with_scoreboard(|board| {
        for (rank, e) in board.entries().iter().enumerate() {
            let medal = match rank {
                0 => "<span style='color:gold'>🏆</span>",
                1 => "<span style='color:silver'>🏆</span>",
                2 => "<span style='color:peru'>🏆</span>",
                _ => "",
            };
            if medal.is_empty() {
                let _ = write!(out, "<tr><td>{}</td>", rank + 1);
            } else {
                let _ = write!(out, "<tr><td>{medal}</td>");
            }
            let _ = write!(
                out,
                "<td title='{}'>{}</td><td class='mono'>{}</td><td class='mono'>{}</td>\
                 <td class='utc' data-ntime='{}'>{}</td><td class='mono'>{:08X}</td><td class='mono'>{:08X}</td></tr>",
                e.difficulty as u64,
                diff_suffix(e.difficulty),
                Esc(&e.job_id),
                Esc(&e.extranonce2),
                e.ntime,
                e.ntime,
                e.nonce,
                e.version_bits
            );
        }
    });
    out.push_str("</table><script>document.querySelectorAll('td.utc').forEach(td=>{const d=new Date(td.dataset.ntime*1000);td.textContent=d.toISOString().replace('T',' ').slice(0,19)})</script>");
    Reply::html(out)
}

pub async fn swarm() -> Reply {
    let ip = super::station_ip().map(|c| {
        let mut t = Text::<16>::new();
        let _ = write!(t, "{}", c.address());
        t
    });
    layout(Page::Swarm, "AxeOS Swarm", |out| {
        let _ = write!(
            out,
            "<div id='swarm' data-ip='{}'><div class='grid grid-4'>\
             <div class='card'><div class='muted'>Total Devices</div><div class='big' id='swarm-total-devices'>0</div><div id='swarm-device-states'></div></div>\
             <div class='card'><div class='muted'>Total Hashrate</div><div class='big' id='swarm-total-hashrate'>0 H/s</div></div>\
             <div class='card'><div class='muted'>Total Power</div><div class='big' id='swarm-total-power'>0 W</div></div>\
             <div class='card'><div class='muted'>Best Diff</div><div class='big' id='swarm-best'>0</div></div></div>\
             <div class='card'><div class='field-row'>\
             <input class='input-text' id='swarm-address' placeholder='Add Device by Address'>\
             <button class='btn' onclick='swarmAdd()'>Add</button>\
             <button class='btn btn-secondary' onclick='swarmScan(this)'>Auto Scan</button>\
             <button class='btn btn-secondary' id='swarm-refresh' onclick='swarmRefresh()'>Refresh</button>\
             <input type='range' id='swarm-refresh-slider' min='5' max='30' value='30' oninput='swarmSetRefresh(this)' title='Refresh Interval'>\
             <span id='swarm-refresh-time' class='muted'>30 s</span>\
             <input class='input-text' id='swarm-filter' placeholder='Filter' oninput='swarmRender()'>\
             <span class='view-toggle'><button class='btn btn-secondary' id='swarm-view-list' onclick='swarmView(false)' title='List View'>☰</button>\
             <button class='btn btn-secondary' id='swarm-view-grid' onclick='swarmView(true)' title='Grid View'>▦</button></span></div></div>\
             <div id='swarm-grid' class='swarm-grid hidden'></div>\
             <div class='card' id='swarm-list' style='overflow-x:auto'><table class='data'><tr>\
             <th class='sortable' data-sort='hostname' onclick='swarmSortBy(this)'>Device</th>\
             <th class='sortable' data-sort='hashRate' onclick='swarmSortBy(this)'>Hashrate</th>\
             <th class='sortable' data-sort='sharesAccepted' onclick='swarmSortBy(this)'>Shares</th>\
             <th class='sortable' data-sort='bestDiff' onclick='swarmSortBy(this)'>Best Diff</th>\
             <th class='sortable' data-sort='uptimeSeconds' onclick='swarmSortBy(this)'>Uptime</th>\
             <th class='sortable' data-sort='power' onclick='swarmSortBy(this)'>Power</th>\
             <th class='sortable' data-sort='temp' onclick='swarmSortBy(this)'>Temp</th>\
             <th class='sortable' data-sort='poolDifficulty' onclick='swarmSortBy(this)'>Pool Diff</th>\
             <th class='sortable' data-sort='ASICModel' onclick='swarmSortBy(this)'>ASIC</th><th></th></tr>\
             <tbody id='swarm-rows'></tbody></table></div></div>\
             <div id='swarm-edit' class='modal hidden'><div class='card'><h3 id='swarm-edit-title'>Edit</h3>\
             <form id='swarm-edit-form' onsubmit='swarmEditSave(event)'>\
             <div class='field'><label class='label' for='se-frequency'>Frequency (MHz)</label>\
             <input class='input-text' type='number' step='any' id='se-frequency' name='frequency' list='se-frequencies'><datalist id='se-frequencies'></datalist></div>\
             <div class='field'><label class='label' for='se-voltage'>Core Voltage (mV)</label>\
             <input class='input-text' type='number' id='se-voltage' name='coreVoltage' list='se-voltages'><datalist id='se-voltages'></datalist></div>\
             <label class='checkbox'><input type='checkbox' id='se-autofan' name='autofanspeed'>Automatic Fan Control</label>\
             <div class='field'><label class='label' for='se-temptarget'>Target Temperature (°C)</label>\
             <input class='input-text' type='number' id='se-temptarget' name='temptarget' min='35' max='66'></div>\
             <div class='field'><label class='label' for='se-minfan'>Minimum Fan Speed (%)</label>\
             <input class='input-text' type='number' id='se-minfan' name='minFanSpeed' min='0' max='100'></div>\
             <div class='field'><label class='label' for='se-fanspeed'>Manual Fan Speed (%)</label>\
             <input class='input-text' type='number' id='se-fanspeed' name='manualFanSpeed' min='0' max='100'></div>\
             <div class='field'><label class='label' for='se-display'>Display</label><select id='se-display'>",
            Esc(ip.as_deref().unwrap_or(""))
        );
        for d in DISPLAYS {
            let _ = write!(out, "<option>{}</option>", Esc(d));
        }
        out.push_str(
            "</select></div><div class='field'><label class='label' for='se-rotation'>Rotation</label><select id='se-rotation'>",
        );
        for r in [0u16, 90, 180, 270] {
            let _ = write!(out, "<option value='{r}'>{r}°</option>");
        }
        out.push_str(
            "</select></div><div class='field'><label class='label' for='se-timeout'>Sleep</label><select id='se-timeout'>",
        );
        display_timeout_options(out, i32::MIN);
        out.push_str(
            "</select></div><label class='checkbox'><input type='checkbox' id='se-invert'>Invert Display Colors</label>\
             <div class='field'><label class='label' for='se-stats'>Data Logging</label><select id='se-stats'>",
        );
        stats_frequency_options(out, u16::MAX);
        out.push_str(
            "</select></div><label class='checkbox hidden' id='se-overheat-row'><input type='checkbox' id='se-overheat'>Overheat Mode</label>\
             <div class='buttons'><button class='btn' type='submit'>Save</button>\
             <button class='btn btn-secondary' type='button' onclick='swarmEditClose()'>Cancel</button></div></form></div></div>",
        );
    })
}

pub async fn logs() -> Reply {
    let host = miner_core::debug::Server::parse(crate::debug::SERVER_URL).map_or("", |s| s.host);
    layout(Page::Logs, "AxeOS Logs", |out| {
        let _ = write!(
            out,
            "<div class='card'><h2>Realtime Logs</h2><div class='field-row' style='margin-bottom:1rem'>\
             <input class='input-text' id='log-filter' placeholder='Case-sensitive filter'>\
             <button class='btn btn-secondary' onclick='toggleLogScroll(this)'>Stop Scrolling</button>\
             <a class='btn btn-secondary' href='/api/system/logs' download='bitaxe-logs.txt'>Download Logs</a>\
             <button class='btn btn-secondary' onclick='clearLogs()'>Clear Logs</button>\
             <span id='debug' class='field-row' hx-get='/fragment/debug' hx-trigger='load, every 2s' hx-swap='innerHTML'></span></div>\
             <div class='logs' id='logs' hx-get='/fragment/logs' hx-trigger='load, every 1s' \
             hx-vals='js:{{after: lastLogId()}}' hx-swap='beforeend'></div></div>\
             <div id='debug-modal' class='modal hidden'><div class='card'><h3>Privacy Warning</h3>\
             <p>Debug hard resets the ASIC and reads all its registers, has it mine fixed jobs for a minute, \
             reads its cores' registers, then has each chip mine fixed jobs alone, also at other addresses: \
             mining stops for four to six minutes. \
             The device then publishes this debug report itself to <strong>{host}</strong>, where anyone can \
             read it. Nothing links the report to this device, here or there.</p>\
             <p>It holds the board, ASIC and firmware versions, the core voltage and frequency settings, the \
             registers' values, the nonces of those fixed jobs counted by core with the ASIC's hash \
             counters, and the bits each chip's nonces set: nothing about you, your network or your pool.</p>\
             <p class='help'>A device publishes each version of the debug report once; this is version {}.</p>\
             <div class='buttons'><button class='btn' hx-post='/debug' hx-target='#debug' hx-swap='innerHTML' \
             onclick=\"document.getElementById('debug-modal').classList.add('hidden')\">Continue</button>\
             <button class='btn btn-secondary' onclick=\"document.getElementById('debug-modal').classList.add('hidden')\">Cancel</button>\
             </div></div></div>",
            miner_core::debug::REPORT_VERSION
        );
    })
}

/// The Logs page's Debug: its button while it may start, and where it stands.
fn debug_part(out: &mut String) {
    use crate::debug::Phase;
    match crate::debug::phase() {
        Phase::Idle => {}
        Phase::Asked | Phase::Dumping => out.push_str(
            "<span class='muted'>Debug: the ASIC is hard reset and its registers read...</span>",
        ),
        Phase::Mining => out.push_str(
            "<span class='muted'>Debug: the ASIC mines fixed jobs for a minute...</span>",
        ),
        Phase::ReadingCores => {
            out.push_str("<span class='muted'>Debug: the ASIC's core registers are read...</span>")
        }
        Phase::ProbingNonces => out.push_str(
            "<span class='muted'>Debug: each chip mines fixed jobs alone, at other addresses...</span>",
        ),
        Phase::Publishing => {
            out.push_str("<span class='muted'>Debug: publishing the report...</span>")
        }
        Phase::Published => out
            .push_str("<span class='text-ok'>&#10004; Debug report published, anonymously</span>"),
        Phase::Failed(reason) => {
            let _ = write!(
                out,
                "<span class='text-error'>Debug failed: {}</span>",
                Esc(reason)
            );
        }
    }
    if crate::debug::refusal().is_none() {
        out.push_str(
            "<button class='btn btn-secondary' title='Hard reset the ASIC, read all its registers, have it mine fixed jobs for a minute, read its cores&#39; registers, have each chip mine alone and publish it all' \
             onclick=\"document.getElementById('debug-modal').classList.remove('hidden')\">Debug</button>",
        );
    }
}

pub async fn debug_live() -> Reply {
    let mut out = String::new();
    debug_part(&mut out);
    Reply::html(out)
}

/// `POST /debug`: the Logs page's Debug button, its htmx request alone (`button`).
pub async fn debug_start(button: bool) -> Reply {
    if !button {
        return Reply::text(
            StatusCode::FORBIDDEN,
            "Debug starts from its button on the Logs page\r\n",
        );
    }
    let started = crate::debug::start();
    let mut out = String::new();
    debug_part(&mut out);
    match started {
        Ok(()) => Reply::html(out),
        Err(reason) => Reply::html(out).toast("error", reason),
    }
}

#[derive(Deserialize)]
pub struct LogQuery {
    after: Option<u32>,
}

pub async fn logs_live(Query(q): Query<LogQuery>) -> Reply {
    let mut out = String::new();
    crate::weblog::for_each_after(q.after.unwrap_or(0), |n, line| {
        let level = line.chars().next().unwrap_or('I');
        let _ = write!(
            out,
            "<div data-id='{n}' class='{level}'>₿ {}</div>",
            Esc(line)
        );
    });
    Reply::html(out)
}

pub async fn system() -> Reply {
    layout(Page::System, "AxeOS System", |out| {
        out.push_str(
            "<div class='card'><h2>System</h2>\
             <div hx-get='/fragment/system' hx-trigger='load, every 5s' hx-swap='innerHTML'></div>\
             <div class='buttons'><button class='btn' hx-post='/system/identify' hx-swap='none'>Identify device</button></div></div>",
        );
    })
}

pub async fn system_live() -> Reply {
    let s = status::get();
    let set = settings::get();
    let partitions = ota::partitions().await;
    let uptime = Instant::now().as_secs();
    let rssi = net::wifi_rssi();
    let mut out = String::with_capacity(4096);
    let asic_type = {
        let mut t = Text::<32>::new();
        let count = s.asic_count.max(board::ASIC_COUNT);
        if count > 1 {
            let _ = write!(t, "{count}x ");
        }
        let _ = t.push_str(board::ASIC_MODEL);
        t
    };
    let _ = write!(
        out,
        "<table class='rows left'>\
         <tr><td>Device Model</td><td style='color:{}'>{}</td></tr>\
         {}\
         <tr class='gap'><td>ASIC Type</td><td>{}</td></tr>\
         <tr><td>Uptime</td><td>{}</td></tr>\
         <tr><td>Total Uptime</td><td>{}</td></tr>",
        board::SWARM_COLOR,
        env!("BOARD_NAME"),
        match env!("BOARD_VERSION") {
            "" => "",
            _ => concat!(
                "<tr><td>Board Version</td><td>",
                env!("BOARD_VERSION"),
                "</td></tr>"
            ),
        },
        asic_type,
        date_ago(uptime, 7, false),
        date_ago(crate::system::total_uptime(), 7, false)
    );
    let total_hashes = crate::system::total_hashes(s.total_hashes);
    if total_hashes > 0.0 {
        let _ = write!(
            out,
            "<tr><td>Total Log2 Work</td><td>{:.6}</td></tr><tr><td>Total Hashes</td><td>{:.0}</td></tr>",
            log2(total_hashes),
            total_hashes
        );
    }
    let ip = super::station_ip();
    let mut ip_text = Text::<16>::new();
    if let Some(c) = ip {
        let _ = write!(ip_text, "{}", c.address());
    }
    let (signal, colour) = match rssi {
        Some(r) if r > -50 => ("Excellent", "green"),
        Some(r) if r > -60 => ("Good", "blue"),
        Some(r) if r > -70 => ("Fair", "orange"),
        Some(_) => ("Weak", "red"),
        None => ("", ""),
    };
    let _ = write!(
        out,
        "<tr class='gap'><td>Reset Reason</td><td>{}</td></tr>\
         <tr><td>Wi-Fi SSID</td><td><span sensitive-data>{}</span></td></tr>\
         <tr><td>Wi-Fi Status</td><td>{}</td></tr>\
         <tr><td>Wi-Fi RSSI</td><td>{} dBm <span class='{colour}'>{signal}</span></td></tr>\
         <tr><td>Wi-Fi IPv4</td><td>{}</td></tr>\
         <tr><td>Wi-Fi IPv6</td><td><span sensitive-data>{}</span></td></tr>\
         <tr class='gap'><td>MAC Address</td><td><span sensitive-data>{}</span></td></tr>\
         <tr><td>Free Heap Memory</td><td>{:.1} kB</td></tr>\
         <tr class='gap'><td>• Internal</td><td>{:.1} kB</td></tr>\
         <tr><td>Firmware Version</td><td>{}</td></tr>\
         <tr><td>Running Partition</td><td>{}</td></tr></table>",
        crate::system::reset_reason(),
        Esc(&set.ssid),
        Esc(&s.wifi_status),
        rssi.unwrap_or(0),
        ip_text,
        ip.map(|_| super::station_ipv6())
            .map_or(String::new(), |a| alloc::format!("{a}")),
        super::mac_address(),
        stats::free_heap() as f32 / 1000.0,
        stats::free_heap() as f32 / 1000.0,
        api::VERSION,
        partitions
            .iter()
            .find(|p| p.current)
            .map_or("factory", |p| p.label.as_str())
    );
    Reply::html(out)
}

/// The value and outputs of the coinbase: the miner's first, starred.
fn coinbase_outputs(out: &mut String, c: &miner_core::coinbase::CoinbaseInfo) {
    let btc = |sats: u64| sats as f64 / 100_000_000.0;
    let _ = write!(
        out,
        "<tr><td title='Total value of the transaction outputs'>Value</td><td>{:.8} BTC</td></tr><tr><td>Outputs</td><td>",
        btc(c.total_value)
    );
    let user = c.outputs.iter().filter(|o| o.is_user);
    let others = c.outputs.iter().filter(|o| !o.is_user);
    for output in user.chain(others) {
        if output.value == 0 {
            let _ = write!(
                out,
                "<div class='output'><span class='mono small'>{}</span></div>",
                Esc(&output.address)
            );
            continue;
        }
        out.push_str("<div class='output'>");
        if output.is_user {
            let _ = write!(
                out,
                "<span title='Your payout address'><b sensitive-data>{}</b> ★</span>",
                Esc(&short_address(&output.address))
            );
        } else {
            let _ = write!(
                out,
                "<span title='{0}'>{1}</span>",
                Esc(&output.address),
                Esc(&short_address(&output.address))
            );
        }
        let _ = write!(out, "<span>{:.8} BTC</span></div>", btc(output.value));
    }
    if c.others_count > 0 {
        let _ = write!(
            out,
            "<div class='output muted'><span title='Further payout outputs, not listed individually'>+ {} other recipient{}</span><span>{:.8} BTC</span></div>",
            c.others_count,
            if c.others_count == 1 { "" } else { "s" },
            btc(c.others_value)
        );
    }
    out.push_str("</td></tr>");
}

/// An address cut to its first 10 and last 8 characters.
fn short_address(address: &str) -> Text<32> {
    let mut text = Text::new();
    let count = address.chars().count();
    if count <= 22 {
        let _ = text.push_str(address);
    } else {
        let head: Text<16> = address.chars().take(10).collect();
        let tail: Text<16> = address.chars().skip(count - 8).collect();
        let _ = write!(text, "{head}…{tail}");
    }
    text
}

pub async fn system_identify() -> Reply {
    let message = if api::toggle_identify() {
        "The device says \"Hi!\" for 30 seconds."
    } else {
        "The device no longer says \"Hi!\"."
    };
    Reply::html(String::new()).toast("success", message)
}

// ---- forms

/// Applies a settings object built by `build`, and answers with a toast.
async fn save(
    build: impl FnOnce(&mut JsonWriter<&mut String>),
    saved: &str,
    restart: bool,
) -> Reply {
    let mut body = String::new();
    {
        let mut j = JsonWriter::new(&mut body);
        j.begin_object();
        build(&mut j);
        j.end_object();
        let _ = j.finish();
    }
    match api::apply_settings(&body).await {
        Ok(_) if restart => Reply::html(String::new()).toast("warning", RESTART_NEEDED),
        Ok(_) => Reply::html(String::new()).toast("success", saved),
        Err(_) => Reply::html(String::new())
            .with_status(StatusCode::BAD_REQUEST)
            .toast("error", "Invalid settings"),
    }
}

/// The display sleep choices (minutes; 0 always off, -1 always on), as `<option>`s.
fn display_timeout_options(out: &mut String, current: i32) {
    for m in [0i32, 1, 2, 5, 15, 30, 60, 120, 240, 480, -1] {
        let label: Text<32> = match m {
            0 => "Always Off".try_into().unwrap_or_default(),
            -1 => "Always On".try_into().unwrap_or_default(),
            m => {
                let mut t = Text::new();
                let _ = write!(t, "Timeout: {}", date_ago(m as u64 * 60, 1, false));
                t
            }
        };
        let _ = write!(
            out,
            "<option value='{m}'{}>{label}</option>",
            selected(current == m)
        );
    }
}

/// The statistics sampling choices (seconds; 0 disabled), as `<option>`s.
fn stats_frequency_options(out: &mut String, current: u16) {
    for f in [0u16, 1, 2, 5, 10, 30, 60, 120, 360, 840, 1680, 3600] {
        let label: Text<64> = if f == 0 {
            "Disabled".try_into().unwrap_or_default()
        } else {
            let mut t = Text::new();
            let _ = write!(
                t,
                "Every {} for {}",
                date_ago(u64::from(f), 1, false),
                date_ago(u64::from(f) * stats::STATS_LIMIT as u64, 1, false)
            );
            t
        };
        let _ = write!(
            out,
            "<option value='{f}'{}>{label}</option>",
            selected(current == f)
        );
    }
}

fn checked(on: bool) -> &'static str {
    if on {
        " checked"
    } else {
        ""
    }
}

fn selected(on: bool) -> &'static str {
    if on {
        " selected"
    } else {
        ""
    }
}

fn network_form(out: &mut String, set: &Settings) {
    let _ = write!(
        out,
        "<div class='card'><h2>Network Configuration</h2><form hx-post='/network' hx-swap='none'>\
         <div class='field'><label title='Name of the device on your local network'>Hostname</label>\
         <input class='input-text' name='hostname' required maxlength='32' value='{}'></div>\
         <div class='field'><label>Wi-Fi SSID</label><div class='field-row'>\
         <input class='input-text' id='ssid' name='ssid' required maxlength='32' value='{}'>\
         <button type='button' class='btn btn-secondary' title='Scan Wi-Fi' hx-get='/fragment/wifi-scan' \
         hx-target='#wifi-list' hx-indicator='#wifi-list'>",
        Esc(&set.hostname),
        Esc(&set.ssid)
    );
    svg(out, icon::SEARCH);
    let _ = write!(
        out,
        "</button></div><div id='wifi-list'></div></div>\
         <div class='field'><label>Wi-Fi Password</label>\
         <input class='input-text' type='password' name='wifiPass' maxlength='63' placeholder='Enter Wi-Fi password' value='{HIDDEN_PASSWORD}'></div>\
         <label class='checkbox' title='Your device will sync with a DHCP-provided NTP server, or the nearest if not provided'>\
         <input type='checkbox' name='useNTP' value='true'{}>Enable Time Sync</label>\
         <div class='buttons'><button class='btn' type='submit'>Save</button>\
         <button class='btn btn-secondary' type='button' hx-post='/api/system/restart' hx-swap='none' \
         hx-confirm='Are you sure you want to restart the device?'>Restart</button></div></form></div>",
        checked(set.use_ntp)
    );
}

pub async fn network() -> Reply {
    let set = settings::get();
    layout(Page::Network, "AxeOS Network", |out| {
        network_form(out, &set)
    })
}

#[derive(Deserialize)]
pub struct NetworkForm {
    hostname: Text<40>,
    ssid: Text<32>,
    #[serde(rename = "wifiPass")]
    wifi_pass: Option<Text<64>>,
    #[serde(rename = "useNTP")]
    use_ntp: Option<bool>,
}

pub async fn save_network(Form(f): Form<NetworkForm>) -> Reply {
    let restart = settings::with(|s| {
        s.ssid != f.ssid.as_str()
            || f.wifi_pass
                .as_deref()
                .is_some_and(|p| p != HIDDEN_PASSWORD && p != s.wifi_pass)
            || s.use_ntp != f.use_ntp.unwrap_or(false)
    });
    save(
        |j| {
            j.field_str("hostname", &f.hostname)
                .field_str("ssid", &f.ssid);
            if let Some(p) = &f.wifi_pass {
                j.field_str("wifiPass", p);
            }
            j.field_bool("useNTP", f.use_ntp.unwrap_or(false));
        },
        "Saved network settings",
        restart,
    )
    .await
}

pub async fn wifi_scan() -> Reply {
    let mut out = String::new();
    match net::scan().await {
        Some(mut networks) => {
            networks.sort_unstable_by_key(|n| core::cmp::Reverse(n.rssi));
            let mut seen: heapless::Vec<Text<32>, { net::SCAN_MAX }> = heapless::Vec::new();
            out.push_str(
                "<div class='card' style='margin-top:.5rem'><h5>Select Wi-Fi Network</h5>",
            );
            for n in networks.iter().filter(|n| n.rssi >= -80) {
                if seen.contains(&n.ssid) {
                    continue;
                }
                let _ = seen.push(n.ssid.clone());
                let _ = write!(
                    out,
                    "<button type='button' class='btn btn-secondary' style='margin:.25rem' title='{0} ({1} dBm)' \
                     onclick=\"document.getElementById('ssid').value=this.dataset.ssid;this.closest('#wifi-list').innerHTML=''\" \
                     data-ssid='{0}'>{0} <small>{1} dBm</small></button>",
                    Esc(&n.ssid),
                    n.rssi
                );
            }
            out.push_str("</div>");
            Reply::html(out)
        }
        None => Reply::html(out).toast("error", "Failed to scan Wi-Fi networks"),
    }
}

pub async fn settings_page() -> Reply {
    let set = settings::get();
    layout(Page::Settings, "AxeOS Settings", |out| {
        out.push_str("<div class='card'><h2>Settings</h2>");
        if crate::autotune::running() {
            out.push_str("<div class='message info'>An <a href='/autotune'>auto-tune</a> test is running: the ASIC runs at its points, not at the frequency and core voltage below. Saving another frequency or core voltage stops it.</div>");
        }
        if set.overclock_enabled {
            out.push_str("<div class='message warn'>Custom settings can cause damage &amp; system instability. Only modify these settings if you understand the risks of running outside designed parameters.</div>");
        }
        out.push_str("<form hx-post='/settings' hx-swap='none'><div class='grid grid-2'><div>");
        // frequency and core voltage
        let option = |out: &mut String, value: u16, current: f32, default: u16| {
            let _ = write!(
                out,
                "<option value='{value}'{}>{value}{}</option>",
                selected((current - f32::from(value)).abs() < 0.5),
                if value == default { " (Default)" } else { "" }
            );
        };
        if set.overclock_enabled {
            let _ = write!(
                out,
                "<div class='field'><label>Frequency</label><input class='input-text' type='number' name='frequency' value='{}'></div>\
                 <div class='field'><label>Core Voltage</label><input class='input-text' type='number' name='coreVoltage' value='{}'></div>",
                set.frequency, set.core_voltage
            );
        } else {
            out.push_str("<div class='field'><label>Frequency</label><select name='frequency'>");
            if !board::FREQUENCY_OPTIONS
                .iter()
                .any(|&f| (set.frequency - f32::from(f)).abs() < 0.5)
            {
                let _ = write!(
                    out,
                    "<option value='{0}' selected>{0} (Custom)</option>",
                    set.frequency
                );
            }
            for &f in board::FREQUENCY_OPTIONS {
                option(out, f, set.frequency, board::HASH_FREQ_MHZ as u16);
            }
            out.push_str("</select></div><div class='field'><label>Core Voltage</label><select name='coreVoltage'>");
            if !board::VOLTAGE_OPTIONS.contains(&set.core_voltage) {
                let _ = write!(
                    out,
                    "<option value='{0}' selected>{0} (Custom)</option>",
                    set.core_voltage
                );
            }
            let default_mv = (board::VCORE * 1000.0 + 0.5) as u16;
            for &v in board::VOLTAGE_OPTIONS {
                option(out, v, f32::from(set.core_voltage), default_mv);
            }
            out.push_str("</select></div>");
        }
        if set.overheat_mode {
            out.push_str(
                "<div class='field'><button class='btn btn-danger' type='submit' name='overheat_mode' value='0' style='width:100%'>Disable Overheat Mode</button>\
                 <div class='help'>Make sure to reset Frequency and Voltage before clicking this button.</div></div>",
            );
        }
        let _ = write!(
            out,
            "<label class='checkbox'><input type='checkbox' name='autofanspeed' value='true' id='autofan'{} \
             onchange=\"document.getElementById('fan-auto').classList.toggle('hidden',!this.checked);document.getElementById('fan-manual').classList.toggle('hidden',this.checked)\">\
             Automatic Fan Control</label>\
             <div id='fan-auto'{}><div class='field'><label>Target Temperature: <output>{}</output> °C</label>\
             <input type='range' name='temptarget' min='35' max='66' value='{2}' oninput='this.previousElementSibling.firstElementChild.value=this.value'></div>\
             <div class='field'><label>Minimum Fan Speed: <output>{}</output> %</label>\
             <input type='range' name='minFanSpeed' min='0' max='99' value='{3}' oninput='this.previousElementSibling.firstElementChild.value=this.value'></div></div>\
             <div id='fan-manual'{}><div class='field'><label>Fan Speed: <output>{}</output> %</label>\
             <input type='range' name='manualFanSpeed' min='0' max='100' value='{5}' oninput='this.previousElementSibling.firstElementChild.value=this.value'></div></div>",
            checked(set.auto_fan_speed),
            if set.auto_fan_speed { "" } else { " class='hidden'" },
            set.temp_target,
            set.min_fan_speed,
            if set.auto_fan_speed { " class='hidden'" } else { "" },
            set.manual_fan_speed
        );
        // display
        out.push_str("</div><div><h3>Display</h3><div class='field'><label>Type</label><select name='display'>");
        for d in DISPLAYS {
            let _ = write!(
                out,
                "<option{}>{}</option>",
                selected(set.display == d),
                Esc(d)
            );
        }
        out.push_str(
            "</select></div><div class='field'><label>Rotation</label><select name='rotation'>",
        );
        for r in [0u16, 90, 180, 270] {
            let _ = write!(
                out,
                "<option value='{r}'{}>{r}°</option>",
                selected(set.rotation == r)
            );
        }
        out.push_str(
            "</select></div><div class='field'><label>Sleep</label><select name='displayTimeout'>",
        );
        display_timeout_options(out, set.display_timeout);
        let _ = write!(
            out,
            "</select></div><label class='checkbox'><input type='checkbox' name='invertscreen' value='true'{}>Invert Display Colors</label>\
             <h3>Statistics</h3><div class='field'><label>Data Logging</label><select name='statsFrequency'>",
            checked(set.invert_screen)
        );
        stats_frequency_options(out, set.stats_frequency);
        out.push_str(
            "</select></div></div></div><div class='buttons'><button class='btn' type='submit'>Save</button>\
             <button class='btn btn-secondary' type='button' hx-post='/api/system/restart' hx-swap='none' \
             hx-confirm='Are you sure you want to restart the device?'>Restart</button>\
             <a class='btn btn-secondary' href='/autotune' title='Find the most efficient frequency and core voltage'>Auto-tune</a>",
        );
        if crate::cores::supported() {
            out.push_str(
                "<a class='btn btn-secondary' href='/cores' title='Check each core of the ASIC'>Core Diagnosis</a>",
            );
        }
        out.push_str("</div></form></div>");
    })
}

/// The core diagnosis: its start form, where it stands, and each chip's cores, which `app.js`
/// draws from `/api/system/cores`.
pub async fn cores() -> Reply {
    use miner_core::core_diag::{CLOCK_PERCENT, DEFAULT_DURATION_S, ERROR_MIN, ERROR_PERCENT};
    layout(Page::Settings, "AxeOS Core Diagnosis", |out| {
        let counts = crate::cores::counts_cores();
        out.push_str(
            "<div class='card' id='cores'><h2>Core Diagnosis</h2>\
             <p class='muted'>Checks each core of the ASIC while it mines on the pool. ",
        );
        out.push_str(if counts {
            "Every core counts the hashes it finds at difficulty 1 (its hits); its chip checks each one \
             again and returns the good ones as nonces. For the time chosen the chips return every nonce of \
             difficulty 1, counted by the core that found it: a core's hits that never came back are its \
             errors. Each core's hash clock is measured at the end."
        } else {
            "For the time chosen the chips return every nonce of difficulty 1, and each good one is counted \
             by the core that found it (its hits), which finds the dead and slow cores. This ASIC has no hit \
             count of its cores to read: the hits a core finds and never returns, its errors, and its hash \
             clock are not measured."
        });
        out.push_str(" Mining goes on meanwhile, with the same shares and statistics.</p>");
        if !crate::cores::supported() {
            out.push_str(
                "<div class='message info'>The ASIC of this board cannot be diagnosed core by core: \
                 it does not tell which core found a nonce.</div></div>",
            );
            return;
        }
        // hits a second of a core with every small core, at the frequency set
        let hits_per_s = crate::settings::with(|s| s.frequency) as f64
            * 1e6
            * crate::cores::small_cores().per_core as f64
            / 4_294_967_296.0;
        let _ = write!(
            out,
            "<div id='cd-status' class='at-status'></div>\
             <form id='cd-form' onsubmit='coresStart(event)'><div class='field'><label>Duration</label>\
             <select name='duration' id='cd-duration'>"
        );
        for (seconds, label) in [
            (30, "30 s"),
            (60, "1 min"),
            (120, "2 min"),
            (300, "5 min"),
            (600, "10 min"),
        ] {
            let selected = if seconds == DEFAULT_DURATION_S {
                " selected"
            } else {
                ""
            };
            let _ = write!(out, "<option value='{seconds}'{selected}>{label}</option>");
        }
        let _ = write!(
            out,
            "</select></div><div class='help'>Longer is more precise: a core finds about {hits_per_s:.1} hits a second. "
        );
        if counts {
            let _ = write!(
                out,
                "A core is in error from {ERROR_MIN} errors that are {ERROR_PERCENT} % of its hits, slow when far \
                 below the median of its chip, and its clock off beyond {CLOCK_PERCENT} % of its chip's median."
            );
        } else {
            out.push_str(
                "A core is dead without a hit, slow when far below the median of its chip.",
            );
        }
        out.push_str(
            "</div>\
             <div class='buttons'><button class='btn' type='submit' id='cd-start'>Start</button>\
             <button class='btn btn-danger hidden' type='button' id='cd-stop' onclick='coresStop()'>Stop</button></div>\
             </form></div>",
        );
        if crate::coretune::supported() {
            use miner_core::core_tune::{MIN_TRIAL_S, STEP_MHZ};
            let _ = write!(
                out,
                "<div class='card hidden' id='cd-tune'><h2>Weak Cores</h2>\
                 <p class='muted'>A core in error at the chip's clock can find its hashes right a little slower. \
                 The cores the last diagnosis found in error can run on a second clock {STEP_MHZ} MHz below the \
                 chip's, with as many healthy cores slowed in each other hash domain: the hash domains are tiers of \
                 the chip's supply in series, and a domain whose cores draw less takes voltage from the others. A \
                 diagnosis then tries it, as long as the last one and at least {MIN_TRIAL_S} s: the slower clock is \
                 kept when the chip's errors fall by a quarter and its nonces do not, undone otherwise, and dropped \
                 if a hash domain stops. Kept, it is put back after each start of the chips, at the same frequency \
                 only.</p><div class='cd-tune-body'></div></div>"
            );
        }
        out.push_str("<div id='cd-result'></div>");
    })
}

/// A group of number fields of the auto-tune form: its label, then each field's caption, name,
/// value and range.
fn autotune_fields(out: &mut String, label: &str, fields: &[(&str, &str, f32, u32, u32)]) {
    let _ = write!(
        out,
        "<div class='field'><label>{label}</label><div class='field-row at-fields'>"
    );
    for &(caption, name, value, min, max) in fields {
        let _ = write!(
            out,
            "<label>{caption}<input class='input-text' type='number' name='{name}' value='{value}' \
             min='{min}' max='{max}' step='any' required></label>"
        );
    }
    out.push_str("</div></div>");
}

/// The auto-tune: its start form, the running point and the heat map of the results, which
/// `app.js` draws from `/api/system/autotune`.
pub async fn autotune() -> Reply {
    use miner_core::autotune::{
        DEFAULT_MEASURE_S, DEFAULT_SETTLE_S, MAX_STEPS, MEASURE_RANGE_S, SETTLE_RANGE_S,
    };
    let b = crate::autotune::board();
    layout(Page::Settings, "AxeOS Auto-tune", |out| {
        let _ = write!(
            out,
            "<div class='card' id='autotune'><h2>Auto-tune</h2>\
             <p class='muted'>Tries the ASIC over a grid of core voltages and frequencies while it mines on the pool: \
             for each core voltage from the lowest, the frequencies from the lowest upward, each point settling {} min, \
             then measured {} min (the time without work from the pool is not counted). \
             The first point of a core voltage that fails (errors, a limit, a chip or hash domain failing) ends that voltage, \
             and the test goes on with the next one. The saved settings are never changed: they come back at the end, \
             and after a restart. The fan follows its settings during the test.</p>\
             <div id='at-status' class='at-status'></div>\
             <form id='at-form' onsubmit='autotuneStart(event)'><div class='grid grid-3'>",
            DEFAULT_SETTLE_S / 60,
            DEFAULT_MEASURE_S / 60
        );
        let (vlo, vhi) = (u32::from(b.voltage_mv.0), u32::from(b.voltage_mv.1));
        let (flo, fhi) = (u32::from(b.frequency_mhz.0), u32::from(b.frequency_mhz.1));
        let range = |r: miner_core::autotune::Range| {
            (f32::from(r.min), f32::from(r.max), f32::from(r.step))
        };
        let (v0, v1, vs) = range(b.voltage);
        let (f0, f1, fs) = range(b.frequency);
        autotune_fields(
            out,
            "Core Voltage (mV)",
            &[
                ("from", "voltageMin", v0, vlo, vhi),
                ("to", "voltageMax", v1, vlo, vhi),
                ("step", "voltageStep", vs, 1, 1000),
            ],
        );
        autotune_fields(
            out,
            "Frequency (MHz)",
            &[
                ("from", "frequencyMin", f0, flo, fhi),
                ("to", "frequencyMax", f1, flo, fhi),
                ("step", "frequencyStep", fs, 1, 1000),
            ],
        );
        let temp = (
            "ASIC °C",
            "maxTemp",
            b.limits.max_temp_c,
            30,
            b.max_temp_c as u32,
        );
        let vr = (
            "VR °C",
            "maxVrTemp",
            b.limits.max_vr_temp_c,
            30,
            b.max_vr_temp_c as u32,
        );
        let power = (
            "Power W",
            "maxPower",
            b.limits.max_power_w,
            1,
            b.max_power_w as u32,
        );
        let hashrate = (
            "Hashrate % min",
            "minHashrate",
            b.limits.min_hashrate_pct,
            0,
            100,
        );
        if b.has_vr_temp {
            autotune_fields(out, "Limits", &[temp, vr, power, hashrate]);
        } else {
            autotune_fields(out, "Limits", &[temp, power, hashrate]);
        }
        out.push_str(
            "</div><details class='at-advanced'><summary>Advanced</summary><div class='grid grid-3'>",
        );
        let durations = [
            (
                "settle",
                "settle",
                DEFAULT_SETTLE_S as f32,
                SETTLE_RANGE_S.0,
                SETTLE_RANGE_S.1,
            ),
            (
                "measured",
                "measure",
                DEFAULT_MEASURE_S as f32,
                MEASURE_RANGE_S.0,
                MEASURE_RANGE_S.1,
            ),
        ];
        autotune_fields(out, "Durations of a point (s)", &durations);
        let _ = write!(
            out,
            "</div><div class='help'>Shorter points are less precise: for checks only. \
             At most {MAX_STEPS} values per axis.</div></details>\
             <div class='help' id='at-estimate'></div>\
             <div class='buttons'><button class='btn' type='submit' id='at-start'>Start</button>\
             <button class='btn btn-danger hidden' type='button' id='at-stop' onclick='autotuneStop()'>Stop</button></div>\
             </form></div>\
             <div class='card'><div class='card-title'>Efficiency</div><div id='at-summary' class='at-summary'></div>\
             <div class='at-map-wrap'><svg id='at-map' role='img' aria-label='Auto-tune heat map'></svg></div>\
             <form id='at-picked' class='at-picked hidden' onsubmit='autotuneRetest(event)'><div id='at-picked-text'></div>\
             <div class='at-picked-row'><label for='at-picked-measure'>Measure each point</label>\
             <input class='input-text' type='number' id='at-picked-measure' min='{0}' max='{1}' step='1' required> s\
             <button class='btn btn-small' type='submit'>Test again</button>\
             <button class='btn btn-small btn-secondary' type='button' id='at-apply' onclick='autotuneApplyPicked()'>Apply</button>\
             <button class='btn btn-small btn-secondary' type='button' onclick='autotunePick([])'>Clear</button>\
             <span class='muted' id='at-picked-estimate'></span></div></form>\
             <div id='at-legend' class='at-legend'></div></div>\
             <form class='card hidden' id='at-extend' onsubmit='autotuneExtend(event)'>\
             <div class='card-title'>Extend the Test</div>\
             <p class='muted'>Adds core voltages and frequencies on either side, by the steps of the test, at most {MAX_STEPS} \
             values per axis. The points measured keep their results: only those added are tested, and those a test stopped or \
             cut had left. A core voltage or a frequency that ended early stays so.</p><div class='grid grid-3'>",
            MEASURE_RANGE_S.0, MEASURE_RANGE_S.1
        );
        // the values are the last test's, which `app.js` fills in
        autotune_fields(
            out,
            "Core Voltage (mV)",
            &[
                ("from", "voltageMin", v0, vlo, vhi),
                ("to", "voltageMax", v1, vlo, vhi),
            ],
        );
        autotune_fields(
            out,
            "Frequency (MHz)",
            &[
                ("from", "frequencyMin", f0, flo, fhi),
                ("to", "frequencyMax", f1, flo, fhi),
            ],
        );
        autotune_fields(out, "Durations of a point (s)", &durations);
        out.push_str(
            "</div><div class='help' id='at-extend-estimate'></div>\
             <div class='buttons'><button class='btn' type='submit' id='at-extend-start'>Extend</button></div></form>",
        );
    })
}

#[derive(Deserialize)]
pub struct SettingsForm {
    frequency: Option<f32>,
    #[serde(rename = "coreVoltage")]
    core_voltage: Option<u16>,
    autofanspeed: Option<bool>,
    temptarget: Option<u16>,
    #[serde(rename = "minFanSpeed")]
    min_fan_speed: Option<u16>,
    #[serde(rename = "manualFanSpeed")]
    manual_fan_speed: Option<u16>,
    display: Option<Text<32>>,
    rotation: Option<u16>,
    #[serde(rename = "displayTimeout")]
    display_timeout: Option<i32>,
    invertscreen: Option<bool>,
    #[serde(rename = "statsFrequency")]
    stats_frequency: Option<u16>,
    overheat_mode: Option<u8>,
}

pub async fn save_settings(Form(f): Form<SettingsForm>) -> Reply {
    let restart = settings::with(|s| {
        f.display.as_deref().is_some_and(|d| d != s.display)
            || f.rotation.is_some_and(|r| r != s.rotation)
            || s.invert_screen != f.invertscreen.unwrap_or(false)
    });
    save(
        |j| {
            if let Some(v) = f.frequency {
                j.field_float("frequency", v.into());
            }
            if let Some(v) = f.core_voltage {
                j.field_num("coreVoltage", v);
            }
            j.field_bool("autofanspeed", f.autofanspeed.unwrap_or(false));
            if let Some(v) = f.temptarget {
                j.field_num("temptarget", v);
            }
            if let Some(v) = f.min_fan_speed {
                j.field_num("minFanSpeed", v);
            }
            if let Some(v) = f.manual_fan_speed {
                j.field_num("manualFanSpeed", v);
            }
            if let Some(v) = &f.display {
                j.field_str("display", v);
            }
            if let Some(v) = f.rotation {
                j.field_num("rotation", v);
            }
            if let Some(v) = f.display_timeout {
                j.field_num("displayTimeout", v);
            }
            j.field_bool("invertscreen", f.invertscreen.unwrap_or(false));
            if let Some(v) = f.stats_frequency {
                j.field_num("statsFrequency", v);
            }
            if f.overheat_mode == Some(0) {
                j.field_num("overheat_mode", 0);
            }
        },
        "Saved settings",
        restart,
    )
    .await
}

pub async fn pool() -> Reply {
    let set = settings::get();
    layout(Page::Pool, "AxeOS Pool", |out| {
        let pools: heapless::Vec<Option<PoolConfig>, MAX_POOLS> =
            set.pools.iter().map(|p| PoolConfig::parse(p)).collect();
        if pools
            .iter()
            .flatten()
            .any(|p| p.user.contains(FACTORY_ADDRESS))
        {
            out.push_str("<div class='message warn'>Warning: You are using the default factory Bitcoin address. Please change the User field to your own Bitcoin address to receive mining rewards.</div>");
        }
        out.push_str(
            "<div class='card'><h2>Active Pool Selection</h2><form id='pool-selection' hx-post='/pool' hx-swap='none'><div class='grid grid-2'>",
        );
        for (label, name, current) in [
            ("Primary Pool", "primaryPoolIndex", set.primary_pool_index),
            (
                "Fallback Pool",
                "secondaryPoolIndex",
                set.secondary_pool_index,
            ),
        ] {
            let _ = write!(
                out,
                "<div class='field'><label>{label}</label><select name='{name}'>"
            );
            for (i, p) in pools.iter().enumerate() {
                match p {
                    Some(p) => {
                        let _ = write!(
                            out,
                            "<option value='{i}'{}>Pool {}: {} ({})</option>",
                            selected(usize::from(current) == i),
                            i + 1,
                            Esc(p.host()),
                            Esc(&p.protocol)
                        );
                    }
                    None => {
                        let _ = write!(
                            out,
                            "<option value='{i}'{}>Pool {}: (not configured)</option>",
                            selected(usize::from(current) == i),
                            i + 1
                        );
                    }
                }
            }
            out.push_str("</select></div>");
        }
        let _ = write!(
            out,
            "</div><label class='checkbox'><input type='checkbox' name='useFallbackStratum' value='true'{}>Mine on the fallback pool</label>\
             <button class='btn' type='submit'>Save</button></form></div>\
             <div class='card'><h2>Pool Configurations ({}/{MAX_POOLS})</h2>",
            checked(set.use_fallback_stratum),
            pools.iter().flatten().count()
        );
        let first_free = pools.iter().position(Option::is_none);
        for (i, p) in pools.iter().enumerate() {
            let shown = p.is_some() || Some(i) == first_free;
            if !shown {
                continue;
            }
            let primary = usize::from(set.primary_pool_index) == i;
            let fallback = usize::from(set.secondary_pool_index) == i;
            let _ = write!(
                out,
                "<details class='pool'><summary><strong>Pool {}</strong>",
                i + 1
            );
            match p {
                Some(p) => {
                    let _ = write!(
                        out,
                        "<span class='badge blue'>{}</span>",
                        if p.is_datum() {
                            "DATUM"
                        } else if p.is_sv2() {
                            "Stratum V2"
                        } else {
                            "Stratum V1"
                        }
                    );
                    if primary {
                        out.push_str("<span class='badge green'>Primary</span>");
                    }
                    if fallback {
                        out.push_str("<span class='badge amber'>Fallback</span>");
                    }
                    let _ = write!(
                        out,
                        "<span class='muted'>{}:{}</span>",
                        Esc(p.host()),
                        p.effective_port()
                    );
                }
                None => out.push_str("<span class='muted'>(not configured) — Add Pool</span>"),
            }
            let _ = write!(
                out,
                "</summary><div class='pool-form' hx-get='/fragment/pool/{i}' hx-trigger='toggle once from:closest details' \
                 hx-swap='innerHTML'><span class='muted'>Loading…</span></div></details>"
            );
        }
        // AxeOS saves the whole page at once
        out.push_str(
            "<div class='buttons'><button class='btn' type='button' onclick='savePools()'>Save All</button></div></div>",
        );
    })
}

/// `GET /fragment/pool/{i}`: the form of pool slot `i`, loaded when its entry is opened.
pub async fn pool_form(i: usize) -> Reply {
    let (json, primary, fallback) = settings::with(|s| {
        (
            s.pools.get(i).cloned().unwrap_or_default(),
            usize::from(s.primary_pool_index) == i,
            usize::from(s.secondary_pool_index) == i,
        )
    });
    let p = PoolConfig::parse(&json);
    let mut out = String::with_capacity(4096);
    {
        let out = &mut out;
        let (url, port, user, diff, xn) = p.as_ref().map_or(("", 3333, "", 0, false), |p| {
            (
                p.host(),
                p.effective_port(),
                p.user.as_str(),
                p.suggested_difficulty,
                p.extranonce_subscribe,
            )
        });
        let (sv2, standard, key, require_auth) =
            p.as_ref().map_or((false, false, "", false), |p| {
                (
                    p.is_sv2(),
                    p.sv2_channel_type == "standard",
                    p.sv2_authority_key.as_str(),
                    p.sv2_require_auth,
                )
            });
        let datum = p.as_ref().is_some_and(|p| p.is_datum());
        let sl = p.as_ref().is_some_and(|p| p.is_sl());
        let (payout_address, graffiti) = p.as_ref().map_or(("", ""), |p| {
            (p.payout_address.as_str(), p.graffiti.as_str())
        });
        let (payout_address, graffiti) = (Esc(payout_address), Esc(graffiti));
        let sl_selected = selected(sl);
        let (decode, share_warning) = p
            .as_ref()
            .map_or((true, true), |p| (p.decode_coinbase, p.share_warning));
        let (decode, share_warning) = (checked(decode), checked(share_warning));
        let (datum_key, node_url, node_port, node_user, node_password, datum_tag) =
            p.as_ref().map_or(("", "", 0, "", false, ""), |p| {
                (
                    p.datum_pool_key.as_str(),
                    p.datum_node_url.as_str(),
                    p.datum_node_port,
                    p.datum_node_user.as_str(),
                    !p.datum_node_password.is_empty(),
                    p.datum_coinbase_tag.as_str(),
                )
            });
        let mut tls = String::new();
        if cfg!(feature = "tls") {
            let mode = p.as_ref().map_or(0, |p| p.tls);
            tls.push_str("<div class='field'><label>Connection Security</label>");
            for (value, label) in [
                (0, "No TLS"),
                (1, "TLS (System certificate)"),
                (2, "TLS (Custom CA certificate)"),
            ] {
                let _ = write!(
                        tls,
                        "<label class='radio'><input type='radio' name='stratumTLS' value='{value}'{}>{label}</label>",
                        checked(mode == value)
                    );
            }
            let _ = write!(
                    tls,
                    "</div><div class='field'><label>CA Certificate (Custom CA certificate)</label>\
                     <textarea class='input-text mono' name='stratumCert' rows='4' placeholder='-----BEGIN CERTIFICATE-----'>{}</textarea></div>",
                    Esc(&crate::pool::stored_certificate(i))
                );
        }
        // the saved pool's, so a change shows once saved
        let insecure = match &p {
            Some(p) if p.is_insecure() && p.is_sl() => {
                "<div class='message warn'><strong>Unencrypted Stratum Local:</strong> it is made \
                 for the local network; with a server outside it, anyone between your miner and \
                 the server can redirect your hashrate.</div>"
            }
            Some(p) if p.is_insecure() => {
                "<div class='message warn'><strong>Unencrypted Stratum V1:</strong> anyone between \
                 your miner and the pool can redirect your hashrate. Switch to TLS or Stratum V2. \
                 If your pool supports neither, ask them to add it.</div>"
            }
            _ => "",
        };
        // only the chosen protocol's fields are shown; the others' are kept and saved with them
        let hide = |shown: bool| if shown { "" } else { " class='hidden'" };
        let (hide_sv1, hide_sv2, hide_datum, hide_sl) = (
            hide(!sv2 && !datum && !sl),
            hide(sv2),
            hide(datum),
            hide(sl),
        );
        let _ = write!(
                out,
                "<form data-pool='{i}' onsubmit='savePool(event)'>{insecure}<div class='grid grid-2'>\
                 <div class='field'><label>Protocol</label><select name='stratumProtocol' onchange='poolProtocol(this)'>\
                 <option value='SV1'{}>Stratum V1</option><option value='SV2'{}>Stratum V2</option><option value='DATUM'{}>DATUM</option><option value='SL'{sl_selected}>Stratum Local</option></select></div>\
                 <div class='field'><label>Stratum Host</label><input class='input-text' name='stratumURL' required value='{}'></div>\
                 <div class='field'><label>Stratum Port</label><input class='input-text' type='number' name='stratumPort' min='1' max='65535' required value='{port}'></div>\
                 <div class='field'><label>User</label><input class='input-text' name='stratumUser' required sensitive-data value='{}'></div>\
                 </div><div data-protocol='SV1'{hide_sv1}><div class='grid grid-2'>\
                 <div class='field'><label>Password</label><input class='input-text' type='password' name='stratumPassword' value='{}'></div>\
                 <div class='field'><label>Suggested Difficulty</label><input class='input-text' type='number' name='stratumSuggestedDifficulty' min='0' value='{diff}'></div>\
                 </div><label class='checkbox'><input type='checkbox' name='stratumExtranonceSubscribe' value='true'{}>Enable Extranonce Subscribe</label>{tls}</div>\
                 <div data-protocol='SV2'{hide_sv2}><h4>Stratum V2</h4><div class='grid grid-2'>\
                 <div class='field'><label>Channel Type</label><select name='stratumV2ChannelType'>\
                 <option value='extended'{}>Extended</option><option value='standard'{}>Standard</option></select></div>\
                 <div class='field'><label>Authority Public Key</label><input class='input-text' name='stratumV2AuthorityPubkey' maxlength='128' value='{}'></div>\
                 </div><label class='checkbox'><input type='checkbox' name='stratumV2RequireAuth' value='true'{}>Require Authentication</label></div>\
                 <div data-protocol='DATUM'{hide_datum}><h4>DATUM</h4><p class='muted'>The miner builds its blocks from the templates of a Bitcoin node and mines them for the DATUM pool above; the User is the payout address. Needs a module with PSRAM.</p><div class='grid grid-2'>\
                 <div class='field'><label>Pool Public Key</label><input class='input-text' name='datumPoolPubkey' maxlength='128' placeholder='OCEAN' value='{}'></div>\
                 <div class='field'><label>Coinbase Tag</label><input class='input-text' name='datumCoinbaseTag' maxlength='64' placeholder='{}' value='{}'></div>\
                 <div class='field'><label>Bitcoin Node Host</label><input class='input-text' name='datumNodeURL' maxlength='64' value='{}'></div>\
                 <div class='field'><label>Bitcoin Node RPC Port</label><input class='input-text' type='number' name='datumNodePort' min='0' max='65535' placeholder='{}' value='{}'></div>\
                 <div class='field'><label>Bitcoin Node RPC User</label><input class='input-text' name='datumNodeUser' maxlength='64' value='{}'></div>\
                 <div class='field'><label>Bitcoin Node RPC Password</label><input class='input-text' type='password' name='datumNodePassword' maxlength='64' value='{}'></div>\
                 </div></div>\
                 <div data-protocol='SL'{hide_sl}><h4>Stratum Local</h4><p class='muted'>The Stratum Local server of a Bitcoin node on the local network \
                 (stratum-local://, port 3332): the miner builds the coinbase, whose payout output pays what the template leaves to the miner.</p><div class='grid grid-2'>\
                 <div class='field'><label>Payout Address</label><input class='input-text' name='payoutAddress' maxlength='128' sensitive-data value='{payout_address}'></div>\
                 <div class='field'><label>Graffiti</label><input class='input-text' name='graffiti' maxlength='100' value='{graffiti}'></div>\
                 </div></div>\
                 <label class='checkbox' title='Read the coinbase transaction to show its payout addresses. Turn off when mining another chain than Bitcoin.'>\
                 <input type='checkbox' name='stratumDecodeCoinbase' value='true'{decode}>Decode Coinbase Tx</label>\
                 <label class='checkbox' title='Warn on the dashboard when your share of the coinbase reward is low. Turn off for pools that pay miners directly through many coinbase outputs.'>\
                 <input type='checkbox' name='stratumShareWarning' value='true'{share_warning}>Share Warning</label>\
                 <div class='buttons'><button class='btn' type='submit'>Save</button>",
                selected(!sv2 && !datum && !sl),
                selected(sv2),
                selected(datum),
                Esc(url),
                Esc(user),
                if p.is_some() { HIDDEN_PASSWORD } else { "x" },
                checked(xn),
                selected(!standard),
                selected(standard),
                Esc(key),
                checked(require_auth),
                Esc(datum_key),
                miner_core::pool_config::DATUM_DEFAULT_TAG,
                Esc(datum_tag),
                Esc(node_url),
                miner_core::pool_config::DATUM_DEFAULT_NODE_PORT,
                if node_port == 0 { String::new() } else { alloc::format!("{node_port}") },
                Esc(node_user),
                if node_password { HIDDEN_PASSWORD } else { "" },
            );
        if p.is_some() {
            let _ = write!(
                    out,
                    "<button class='btn btn-secondary' type='button' title='Delete Pool'{} hx-post='/pool/{i}/delete' \
                     hx-swap='none' hx-confirm='Delete Pool {}?'>",
                    if primary || fallback { " disabled" } else { "" },
                    i + 1
                );
            svg(out, icon::TRASH);
            out.push_str("Delete</button>");
        }
        out.push_str("</div></form>");
    }
    Reply::html(out)
}

#[derive(Deserialize)]
pub struct PoolSelectionForm {
    #[serde(rename = "primaryPoolIndex")]
    primary: u16,
    #[serde(rename = "secondaryPoolIndex")]
    secondary: u16,
    #[serde(rename = "useFallbackStratum")]
    use_fallback: Option<bool>,
}

pub async fn save_pools(Form(f): Form<PoolSelectionForm>) -> Reply {
    save(
        |j| {
            j.field_num("primaryPoolIndex", f.primary)
                .field_num("secondaryPoolIndex", f.secondary)
                .field_bool("useFallbackStratum", f.use_fallback.unwrap_or(false));
        },
        "Saved pool settings",
        false,
    )
    .await
}

#[derive(Deserialize)]
pub struct FallbackForm {
    #[serde(rename = "useFallbackStratum")]
    use_fallback: u8,
}

pub async fn use_fallback(Form(f): Form<FallbackForm>) -> Reply {
    let on = f.use_fallback != 0;
    save(
        |j| {
            j.field_bool("useFallbackStratum", on);
        },
        if on {
            "Switched to Fallback pool"
        } else {
            "Switched to Primary pool"
        },
        false,
    )
    .await
}

pub async fn delete_pool(index: usize) -> Reply {
    match api::clear_pool(index).await {
        Ok(()) => Reply::html(String::new())
            .header("HX-Refresh", format_args!("true"))
            .toast("success", "Pool cleared successfully"),
        Err(e) => Reply::html(String::new())
            .with_status(StatusCode::BAD_REQUEST)
            .toast("error", e),
    }
}

/// Accent colours of the theme page: name and value.
const SWATCHES: [(&str, &str); 50] = [
    ("Bright Red", "#F80421"),
    ("Coral Red", "#FF5252"),
    ("Tomato Red", "#FF6347"),
    ("Burnt Orange", "#E64A19"),
    ("Vivid Orange", "#FF7A00"),
    ("Bitcoin Orange", "#F7931A"),
    ("Golden Amber", "#FFB300"),
    ("Metallic Gold", "#E6B800"),
    ("Lemon Yellow", "#FFDD00"),
    ("Chartreuse", "#C0D000"),
    ("Emerald Green", "#4CAF50"),
    ("Lime Green", "#8BC34A"),
    ("Mint Green", "#4DB6AC"),
    ("Spring Green", "#66FF99"),
    ("Olive", "#808000"),
    ("Forest Teal", "#00796B"),
    ("Bright Cyan", "#00BCD4"),
    ("Turquoise", "#40E0D0"),
    ("Aqua", "#00FFFF"),
    ("Dodger Blue", "#2196F3"),
    ("Light Blue", "#81D4FA"),
    ("Deep Blue", "#1976D2"),
    ("Royal Blue", "#2A5CDB"),
    ("Indigo", "#3F51B5"),
    ("Navy Blue", "#1A3C7E"),
    ("Steel Blue", "#4682B4"),
    ("Heliotrope", "#B340FA"),
    ("Hot Pink", "#E91E63"),
    ("Rose Pink", "#FF4081"),
    ("Magenta Purple", "#9C27B0"),
    ("Deep Violet", "#512DA8"),
    ("Lavender", "#9575CD"),
    ("Plum", "#9B2A6E"),
    ("Earth Brown", "#795548"),
    ("Warm Taupe", "#8D6E63"),
    ("Chocolate", "#5D4037"),
    ("Slate Grey", "#607D8B"),
    ("Blue Grey", "#455A64"),
    ("Cool Grey", "#78909C"),
    ("Peach", "#FFAB91"),
    ("Apricot", "#FFD8B1"),
    ("Sand", "#E0C9A8"),
    ("Terracotta", "#E07A5F"),
    ("Rust", "#B74C2E"),
    ("Crimson", "#B71C1C"),
    ("Berry", "#8E24AA"),
    ("Periwinkle", "#8C9EFF"),
    ("Electric Purple", "#BB86FC"),
    ("Neon Green", "#39FF14"),
    ("Acid Lime", "#CCFF00"),
];

pub async fn design() -> Reply {
    let (scheme, color) = settings::with(|s| (s.theme_scheme.clone(), s.theme_color.clone()));
    layout(Page::Theme, "AxeOS Theme", |out| {
        out.push_str("<div class='card'><h2>Theme Configuration</h2><form hx-post='/design' hx-trigger='change' hx-swap='none'><div class='field'><div class='label'>Color Scheme</div>");
        for (value, label) in [("dark", "Dark"), ("light", "Light"), ("white", "White")] {
            let _ = write!(
                out,
                "<label class='radio'><input type='radio' name='colorScheme' value='{value}'{}>{label}</label>",
                checked(scheme == value)
            );
        }
        out.push_str(
            "</div><div class='field'><div class='label'>Theme Color</div><div class='swatches'>",
        );
        for (name, value) in SWATCHES {
            let _ = write!(
                out,
                "<button type='button' class='swatch{}' title='{name}' style='background:{value}' onclick=\"pickColor('{value}')\"></button>",
                if color.eq_ignore_ascii_case(value) { " selected" } else { "" }
            );
        }
        let _ = write!(
            out,
            "</div></div><div class='field'><label>Custom Color</label>\
             <input type='color' id='primary-color' name='primaryColor' value='{}'> <span class='mono'>{}</span></div></form></div>",
            Esc(&color.to_ascii_lowercase()),
            Esc(&color.to_ascii_uppercase())
        );
    })
}

#[derive(Deserialize)]
pub struct ThemeForm {
    #[serde(rename = "colorScheme")]
    scheme: Option<Text<16>>,
    #[serde(rename = "primaryColor")]
    color: Option<Text<16>>,
}

pub async fn save_design(Form(f): Form<ThemeForm>) -> Reply {
    let color = f.color.map(|c| {
        let mut upper = Text::<16>::new();
        for ch in c.chars() {
            let _ = upper.push(ch.to_ascii_uppercase());
        }
        upper
    });
    api::save_theme(f.scheme.as_deref(), color.as_deref()).await;
    Reply::html(String::new()).header("HX-Refresh", format_args!("true"))
}

/// The update lock for the Update page: whether updates are open, and a marker by which the
/// page's script disables the controls that update or activate a firmware.
fn ota_lock_state(out: &mut String) {
    let required = settings::with(|s| s.ota_button_required);
    let remaining = ota::unlock_remaining_s();
    if !required {
        out.push_str(
            "<p class='orange'>Button protection is disabled. Remote updates are allowed.</p>",
        );
    } else if remaining > 0 {
        let _ = write!(
            out,
            "<p class='green'>Updates are unlocked for {remaining} seconds.</p>"
        );
    } else {
        let _ = write!(
            out,
            "<p class='muted'>Updates are locked. Briefly press the BOOT button to unlock updates \
             for {} seconds.</p>",
            ota::UNLOCK_S
        );
    }
    let _ = write!(
        out,
        "<span id='ota-state' data-locked='{}' hidden></span>",
        u8::from(required && remaining == 0)
    );
}

/// `GET /fragment/ota-lock`: the update lock, polled by the Update page.
pub async fn ota_lock() -> Reply {
    let mut out = String::new();
    ota_lock_state(&mut out);
    Reply::html(out)
}

pub async fn update() -> Reply {
    let partitions = ota::partitions().await;
    let mut lock = String::new();
    ota_lock_state(&mut lock);
    layout(Page::Update, "AxeOS Update", |out| {
        let _ = write!(
            out,
            "<div class='card'><h2>Update</h2><p>Current Version: {}</p>\
             <div id='github' data-repo='{repo}' data-asset='{asset}' data-version='{0}' data-download='{download}'>\
             <h3>Latest Release: <button class='btn btn-small' onclick='githubAccess(checkRelease)'>Check</button></h3>\
             <div id='release'></div>\
             <h3>Firmware Integrity: <button id='verify-button' class='btn btn-small' onclick='githubAccess(verifyFirmware)'>Verify</button></h3>\
             <p class='help'>Compares the SHA-256 of the running firmware with the official {asset} of the same release.</p>\
             <div id='verify'></div></div></div>\
             <div id='github-modal' class='modal hidden'><div class='card'><h3>Privacy Warning</h3>\
             <p>Please note, this will connect to <strong>github.com</strong> to look up official releases.</p>\
             <label class='checkbox'><input type='checkbox' id='github-ignore'>Don't show again</label>\
             <div class='buttons'><button class='btn' onclick='githubContinue()'>Continue</button>\
             <button class='btn btn-secondary' onclick='githubCancel()'>Cancel</button></div></div></div>\
             <div class='card'><h3>Update Firmware</h3>\
             <div id='ota-lock' hx-get='/fragment/ota-lock' hx-trigger='every 2s, refresh' hx-swap='innerHTML'>{lock}</div>\
             <label class='btn' data-ota>Browse<input type='file' accept='.bin' class='hidden' data-ota onchange='uploadFirmware(this, false)'></label>\
             <span class='muted'> (esp-miner-rs firmware image, .bin)</span>\
             <label class='checkbox'><input type='checkbox' id='ota-button-required' data-ota onchange='setOtaButtonRequired(this)'{protect}>\
             Require a button press for updates</label>\
             <p class='help'>Also protects custom UI uploads and firmware activation. Disabling requires a BOOT button press. \
             The setting is saved across restarts; enabling locks immediately.</p></div>\
             <div class='card'><h3>Custom Frontend</h3>\
             <label class='checkbox'><input type='checkbox' onchange='setCustomWww(this.checked)'{}>Enable custom web UI</label>\
             <p class='help'>The pages come from the files of the www partition (a SPIFFS image, www.bin) instead of the firmware; \
             the API stays, and /recovery stays the firmware's. A firmware update turns it off.{}</p>\
             <label class='btn' data-ota>Browse<input type='file' accept='.bin' class='hidden' data-ota onchange='uploadFirmware(this, true)'></label>\
             <span class='muted'> (www.bin)</span></div>\
             <div class='card'><h3>Installed Firmware</h3><table class='data'><tr><th>Partition</th><th>Version</th>\
             <th>Build time</th><th>Space</th><th>Actions</th></tr>",
            api::VERSION,
            checked(settings::with(|s| s.use_custom_www)),
            if super::www::has_files() {
                ""
            } else {
                " The www partition holds no web interface yet."
            },
            protect = checked(settings::with(|s| s.ota_button_required)),
            repo = crate::release::RELEASES_REPO,
            asset = crate::release::ASSET,
            download = u8::from(crate::release::AVAILABLE),
        );
        for p in &partitions {
            let _ = write!(out, "<tr><td>{}", Esc(&p.label));
            if p.current {
                out.push_str(" <span class='badge active'>Active</span>");
            }
            let _ = write!(
                out,
                "</td><td>{}</td><td>{} {}</td><td>",
                Esc(p.version.as_deref().unwrap_or("--")),
                Esc(p.compile_date.as_deref().unwrap_or("")),
                Esc(p.compile_time.as_deref().unwrap_or(""))
            );
            if let Some(u) = p.usage_percent {
                let _ = write!(out, "{u}%");
                bar(out, f32::from(u) / 100.0);
            }
            out.push_str("</td><td>");
            if !p.current && p.version.is_some() {
                let _ = write!(
                    out,
                    "<form hx-post='/update/boot' hx-swap='none' hx-confirm='Set {0} as the next boot partition? The device will restart to apply this change.'>\
                     <input type='hidden' name='partition' value='{0}'><button class='btn btn-secondary' type='submit' data-ota>Activate</button></form>",
                    Esc(&p.label)
                );
            }
            out.push_str("</td></tr>");
        }
        out.push_str(
            "</table><div class='buttons'><button class='btn btn-danger' hx-post='/api/system/restart' hx-swap='none' \
             hx-confirm='Are you sure you want to restart the device?'>Restart Device</button></div></div>\
             <div id='update-modal' class='modal hidden'><div class='card'><h3>Updating Firmware</h3>\
             <p id='update-text'>Uploading... 0%</p><div class='bar'><span id='update-bar' style='width:0'></span></div>\
             <p class='help'>Please do not disconnect the power.</p></div></div>",
        );
    })
}

#[derive(Deserialize)]
pub struct BootForm {
    partition: Text<16>,
}

pub async fn boot(Form(f): Form<BootForm>) -> Reply {
    if !ota::update_allowed() {
        return Reply::html(String::new())
            .with_status(StatusCode::FORBIDDEN)
            .toast("error", ota::ACTIVATION_LOCKED);
    }
    match ota::set_boot(&f.partition).await {
        Ok(()) => {
            api::restart_soon();
            Reply::html(String::new()).toast(
                "success",
                "Next boot partition set successfully. Rebooting...",
            )
        }
        Err(e) => Reply::html(String::new())
            .with_status(StatusCode::BAD_REQUEST)
            .toast("error", e),
    }
}
