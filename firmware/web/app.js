"use strict";

// toasts: from `HX-Trigger: {"toast": {"level": "success", "message": "..."}}` or showToast()
function showToast(level, message) {
  const box = document.getElementById("toasts");
  if (!box) return;
  const t = document.createElement("div");
  t.className = "toast " + level;
  t.textContent = message;
  box.appendChild(t);
  setTimeout(() => t.remove(), 4000);
}

document.addEventListener("toast", (e) => showToast(e.detail.level || "info", e.detail.message || ""));
document.addEventListener("htmx:responseError", (e) => {
  const text = (e.detail.xhr && e.detail.xhr.responseText) || "Request failed";
  showToast("error", text.length > 200 ? "Request failed" : text);
});

// sidebar: hidden or shown, remembered on desktop
function toggleMenu() {
  if (window.innerWidth > 991) {
    const hidden = document.body.classList.toggle("menu-hidden");
    try { localStorage.setItem("STATIC_MENU_DESKTOP_INACTIVE", hidden ? "1" : "0"); } catch (_) {}
  } else {
    document.body.classList.toggle("menu-open");
  }
}

document.addEventListener("DOMContentLoaded", () => {
  try {
    if (localStorage.getItem("STATIC_MENU_DESKTOP_INACTIVE") === "1") document.body.classList.add("menu-hidden");
  } catch (_) {}
  if (document.getElementById("swarm")) swarmInit();
  if (document.getElementById("dashboard")) dashboardInit();
});

// Hashrate Registers: each domain's last samples, drawn over its nominal rate after each refresh
// of the dashboard's cards (a new sample when the card's measurement time changed)
const SPARKLINE_SAMPLES = 30;
const sparklineHistory = {};
let sparklineAt = null;
function registersSparklines() {
  const box = document.querySelector("#home-live .sparklines");
  if (!box) return;
  const nominal = Number(box.dataset.nominal) || 1;
  const fresh = box.dataset.at !== sparklineAt;
  sparklineAt = box.dataset.at;
  const height = nominal * 1.5;
  box.querySelectorAll(".sparkline-cell").forEach((cell) => {
    const key = cell.dataset.asic + "-" + cell.dataset.domain;
    const history = sparklineHistory[key] || (sparklineHistory[key] = []);
    if (fresh) {
      history.push(Number(cell.dataset.value) || 0);
      if (history.length > SPARKLINE_SAMPLES) history.shift();
    }
    const pts = history.length === 1 ? [history[0], history[0]] : history;
    const path = pts.map((v, k) => (k ? "L" : "M") + ((k / (pts.length - 1)) * 100).toFixed(1) + " " + Math.min(v, height).toFixed(2)).join(" ");
    const svg = cell.querySelector("svg");
    svg.setAttribute("viewBox", "0 0 100 " + height.toFixed(2));
    svg.innerHTML = '<line x1="0" y1="' + nominal.toFixed(2) + '" x2="100" y2="' + nominal.toFixed(2) + '" class="nominal-line"/>' +
      (pts.length > 1 ? '<path d="' + path + '" class="sparkline-path"/>' : "");
  });
}
document.addEventListener("htmx:afterSwap", (e) => {
  if (e.target && e.target.id === "home-live") registersSparklines();
});

// Dashboard layout: the widgets' order, width (in columns of 12) and visibility, kept in this
// browser; edited in place, the live cards paused meanwhile.
const DASHBOARD_LAYOUT_KEY = "DASHBOARD_LAYOUT_RS";
const DASHBOARD_WIDE_KEY = "DASHBOARD_WIDE_VIEW";
const WIDGETS = [
  ["hashrate", "Hashrate", 3], ["efficiency", "Efficiency", 3], ["shares", "Shares", 3], ["best", "Best Difficulty", 3],
  ["power", "Power", 4], ["heat", "Heat", 4], ["fan", "Fan Speed", 4],
  ["pool", "Pool", 4], ["header", "Block Header", 4], ["misc", "Misc", 4],
  ["registers", "Hashrate Registers", 12], ["chart", "Chart", 12],
];
const WIDGET_SPANS = [3, 4, 6, 8, 12];
window.dashboardEditing = false;
let dashboardLayout = null;
function dashboardDefault() {
  return { order: WIDGETS.map((w) => w[0]), span: Object.fromEntries(WIDGETS.map((w) => [w[0], w[2]])), hidden: [] };
}
function dashboardInit() {
  const layout = dashboardDefault();
  let saved = null;
  try { saved = JSON.parse(localStorage.getItem(DASHBOARD_LAYOUT_KEY) || "null"); } catch (_) {}
  if (saved && Array.isArray(saved.order)) {
    const known = layout.order;
    layout.order = saved.order.filter((id) => known.includes(id)).concat(known.filter((id) => !saved.order.includes(id)));
    for (const [id, span] of Object.entries(saved.span || {})) if (WIDGET_SPANS.includes(span) && id in layout.span) layout.span[id] = span;
    layout.hidden = (saved.hidden || []).filter((id) => known.includes(id));
  }
  dashboardLayout = layout;
  dashboardApply();
  const board = document.getElementById("dashboard");
  board.addEventListener("dragstart", (e) => {
    const widget = e.target.closest && e.target.closest("[data-widget]");
    if (window.dashboardEditing && widget) e.dataTransfer.setData("text/plain", widget.dataset.widget);
  });
  board.addEventListener("dragover", (e) => { if (window.dashboardEditing) e.preventDefault(); });
  board.addEventListener("drop", (e) => {
    const target = e.target.closest && e.target.closest("[data-widget]");
    const moved = e.dataTransfer.getData("text/plain");
    if (!window.dashboardEditing || !target || !moved || moved === target.dataset.widget) return;
    e.preventDefault();
    const order = dashboardLayout.order.filter((id) => id !== moved);
    order.splice(order.indexOf(target.dataset.widget), 0, moved);
    dashboardLayout.order = order;
    dashboardApply();
  });
}
function dashboardSave() {
  try { localStorage.setItem(DASHBOARD_LAYOUT_KEY, JSON.stringify(dashboardLayout)); } catch (_) {}
}
// the layout as style rules: order and visibility at every width, the widths on wide screens
function dashboardApply() {
  let style = document.getElementById("dashboard-layout");
  if (!style) {
    style = document.createElement("style");
    style.id = "dashboard-layout";
    document.head.appendChild(style);
  }
  const sel = (id) => '#dashboard [data-widget="' + id + '"]';
  const order = dashboardLayout.order.map((id, i) => sel(id) + "{order:" + i + "}").join("");
  const hidden = dashboardLayout.hidden.map((id) => sel(id) + "{display:none}").join("");
  const spans = dashboardLayout.order.map((id) => sel(id) + "{grid-column:span " + dashboardLayout.span[id] + "}").join("");
  style.textContent = order + hidden + "@media (min-width: 1201px){" + spans + "}";
}
function dashboardTools(id) {
  const b = (action, arg, title, text) => '<button type="button" onclick="' + action + "('" + id + "'" + arg + ')" title="' + title + '">' + text + "</button>";
  return '<div class="widget-tools">' + b("dashboardMove", ",-1", "Move earlier", "◀") + b("dashboardMove", ",1", "Move later", "▶") +
    b("dashboardResize", ",-1", "Narrower", "−") + b("dashboardResize", ",1", "Wider", "+") + b("dashboardHide", "", "Hide", "✕") + "</div>";
}
function dashboardEdit() {
  window.dashboardEditing = !window.dashboardEditing;
  document.body.classList.toggle("dashboard-editing", window.dashboardEditing);
  document.getElementById("dashboard-edit").title = window.dashboardEditing ? "Save Layout" : "Edit Layout";
  document.querySelectorAll("#dashboard [data-widget]").forEach((w) => {
    w.querySelectorAll(":scope > .widget-tools").forEach((t) => t.remove());
    w.draggable = window.dashboardEditing;
    if (window.dashboardEditing) w.insertAdjacentHTML("afterbegin", dashboardTools(w.dataset.widget));
  });
  if (!window.dashboardEditing) {
    dashboardSave();
    showToast("success", "Saved dashboard layout");
  }
}
// moves a widget past its next visible neighbour
function dashboardMove(id, step) {
  const visible = dashboardLayout.order.filter((w) => !dashboardLayout.hidden.includes(w));
  const i = visible.indexOf(id);
  const other = visible[i + step];
  if (other === undefined) return;
  const order = dashboardLayout.order;
  const a = order.indexOf(id), b = order.indexOf(other);
  [order[a], order[b]] = [order[b], order[a]];
  dashboardApply();
}
function dashboardResize(id, step) {
  const i = WIDGET_SPANS.indexOf(dashboardLayout.span[id]);
  const next = WIDGET_SPANS[Math.max(0, Math.min(WIDGET_SPANS.length - 1, i + step))];
  dashboardLayout.span[id] = next;
  dashboardApply();
}
function dashboardHide(id) {
  if (!dashboardLayout.hidden.includes(id)) dashboardLayout.hidden.push(id);
  dashboardApply();
}
function dashboardReset() {
  dashboardLayout = dashboardDefault();
  dashboardApply();
  dashboardSave();
}
function dashboardWide() {
  const wide = document.body.classList.toggle("wide-view");
  try { localStorage.setItem(DASHBOARD_WIDE_KEY, String(wide)); } catch (_) {}
}
function dashboardWidgets() {
  document.getElementById("widgets-list").innerHTML = WIDGETS.map(([id, name]) =>
    '<label class="checkbox"><input type="checkbox" onchange="dashboardShow(\'' + id + "', this.checked)\"" +
    (dashboardLayout.hidden.includes(id) ? "" : " checked") + ">" + name + "</label>").join("");
  document.getElementById("widgets-panel").classList.remove("hidden");
}
function dashboardShow(id, shown) {
  dashboardLayout.hidden = dashboardLayout.hidden.filter((w) => w !== id);
  if (!shown) dashboardLayout.hidden.push(id);
  dashboardApply();
}
function dashboardWidgetsClose() {
  document.getElementById("widgets-panel").classList.add("hidden");
}

// logs: last line number, scrolling
let logsScroll = true;
function lastLogId() {
  const lines = document.querySelectorAll("#logs [data-id]");
  return lines.length ? lines[lines.length - 1].dataset.id : 0;
}
function toggleLogScroll(button) {
  logsScroll = !logsScroll;
  button.textContent = logsScroll ? "Stop Scrolling" : "Start Scrolling";
}
function clearLogs() {
  const logs = document.getElementById("logs");
  const last = lastLogId();
  logs.innerHTML = "";
  const marker = document.createElement("span");
  marker.dataset.id = last;
  logs.appendChild(marker);
}
document.addEventListener("htmx:afterSwap", (e) => {
  if (e.detail.target.id === "logs") {
    const logs = e.detail.target;
    const filter = document.getElementById("log-filter");
    if (filter && filter.value) {
      logs.querySelectorAll("div[data-id]:not([data-checked])").forEach((line) => {
        line.dataset.checked = "1";
        if (!line.textContent.includes(filter.value)) line.remove();
      });
    }
    while (logs.children.length > 256) logs.firstElementChild.remove();
    if (logsScroll) logs.scrollTop = logs.scrollHeight;
  }
});

// firmware upload: the raw file in the request body
// the firmware, or (`www`) the image of a custom web interface
function uploadFirmware(input, www) {
  const file = input.files[0];
  if (!file) return;
  if (!file.name.endsWith(".bin")) {
    showToast("error", "Incorrect file, looking for a .bin firmware.");
    input.value = "";
    return;
  }
  const modal = document.getElementById("update-modal");
  const text = document.getElementById("update-text");
  const bar = document.getElementById("update-bar");
  modal.classList.remove("hidden");
  const xhr = new XMLHttpRequest();
  xhr.open("POST", www ? "/api/system/OTAWWW" : "/api/system/OTA");
  xhr.setRequestHeader("Content-Type", "application/octet-stream");
  xhr.upload.onprogress = (e) => {
    if (e.lengthComputable) {
      const pct = Math.round((e.loaded / e.total) * 100);
      text.textContent = pct < 100 ? "Uploading... " + pct + "%" : "Applying update...";
      bar.style.width = pct + "%";
    }
  };
  xhr.onload = () => {
    if (xhr.status === 200) {
      text.textContent = (www ? "Web interface" : "Firmware") +
        " updated. The page will reload when the device comes back online.";
      waitForDevice();
    } else {
      modal.classList.add("hidden");
      showToast("error", xhr.responseText || "Update failed");
    }
  };
  xhr.onerror = () => {
    modal.classList.add("hidden");
    showToast("error", "Update failed");
  };
  xhr.send(file);
  input.value = "";
}

function waitForDevice() {
  setTimeout(() => {
    fetch("/api/system/info", { cache: "no-store" })
      .then((r) => (r.ok ? location.reload() : waitForDevice()))
      .catch(waitForDevice);
  }, 3000);
}

// theme: a swatch sets the colour field and submits
function pickColor(color) {
  const input = document.getElementById("primary-color");
  input.value = color;
  input.dispatchEvent(new Event("change", { bubbles: true }));
}

// swarm: devices kept in this browser, read from their own API
const SWARM_KEY = "SWARM_DATA";
// AxeOS keeps its list under the same key, as objects, and only while this holds its version
const SWARM_VERSION_KEY = "SWARM_VERSION";
const SWARM_SORTING_KEY = "SWARM_SORTING";
const SWARM_GRID_VIEW_KEY = "SWARM_GRID_VIEW";
const SWARM_REFRESH_TIME_KEY = "SWARM_REFRESH_TIME";
let swarmGrid = false;
let swarmRefreshTime = 30;
let swarmCountdown = 30;
let swarmSort = { sortField: "address", sortDirection: "asc" };
let swarm = [];
let swarmTimer = null;

function swarmLoad() {
  let stored = [];
  try { stored = JSON.parse(localStorage.getItem(SWARM_KEY) || "[]"); } catch (_) {}
  if (!Array.isArray(stored)) stored = [];
  // an address, or a device of AxeOS's list
  swarm = [];
  for (const entry of stored) {
    const address = typeof entry === "string" ? entry : entry && (entry.connectionAddress || entry.ipv4 || entry.address);
    if (typeof address === "string" && address && !swarm.includes(address)) swarm.push(address);
  }
  if (!swarm.includes(location.host)) swarm.unshift(location.host);
}
function swarmSave() {
  try {
    localStorage.setItem(SWARM_KEY, JSON.stringify(swarm));
    localStorage.removeItem(SWARM_VERSION_KEY);
  } catch (_) {}
}
// whether `info` is a device of the swarm already, under another address
function swarmKnown(info) {
  return swarmLast.some((r) => r.info && ((info.macAddr && r.info.macAddr === info.macAddr) || (info.ipv4 && r.info.ipv4 === info.ipv4)));
}
function swarmInit() {
  swarmLoad();
  try {
    const sort = JSON.parse(localStorage.getItem(SWARM_SORTING_KEY) || "null");
    if (sort && sort.sortField) swarmSort = sort;
  } catch (_) {}
  try {
    swarmGrid = localStorage.getItem(SWARM_GRID_VIEW_KEY) === "true";
    const time = Number(localStorage.getItem(SWARM_REFRESH_TIME_KEY));
    if (time >= 5 && time <= 30) swarmRefreshTime = time;
  } catch (_) {}
  const slider = document.getElementById("swarm-refresh-slider");
  if (slider) slider.value = swarmRefreshTime;
  document.getElementById("swarm-refresh-time").textContent = swarmRefreshTime + " s";
  swarmRefresh();
  swarmTimer = setInterval(swarmTick, 1000);
}
async function swarmAdd() {
  const input = document.getElementById("swarm-address");
  const address = input.value.trim().replace(/^https?:\/\//, "").replace(/\/.*$/, "");
  if (!address) return;
  const info = swarm.includes(address) ? null : await swarmFetch(address, 5000);
  if (swarm.includes(address) || (info && swarmKnown(info))) {
    showToast("warning", "Device already added to the swarm.");
    return;
  }
  swarm.push(address);
  swarmSave();
  input.value = "";
  swarmRefresh();
}
function swarmRemove(address) {
  swarm = swarm.filter((a) => a !== address);
  swarmSave();
  swarmRefresh();
}
// A device's info merged with its ASIC info (model, family colour), as the swarm shows them.
async function swarmFetch(address, timeout) {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), timeout);
  const get = async (path) => {
    const r = await fetch("http://" + address + path, { signal: ctl.signal, cache: "no-store" });
    return r.ok ? r.json() : null;
  };
  try {
    const info = await get("/api/system/info");
    if (!info) return null;
    const asic = await get("/api/system/asic").catch(() => null);
    const merged = Object.assign({}, info, asic || {});
    merged.swarmColor = merged.swarmColor || familyColor(merged.deviceModel);
    return merged;
  } catch (_) {
    return null;
  } finally {
    clearTimeout(timer);
  }
}
function familyColor(model) {
  return { Max: "red", Ultra: "purple", Supra: "blue", UltraHex: "orange", Gamma: "green", GammaTurbo: "cyan" }[model] || "gray";
}
async function swarmScan(button) {
  const ip = (document.getElementById("swarm").dataset.ip || "").split(".");
  if (ip.length !== 4) return;
  button.disabled = true;
  if (swarmLast.length < swarm.length) await swarmRefresh();
  const prefix = ip.slice(0, 3).join(".") + ".";
  const found = [];
  const addresses = [];
  for (let i = 1; i < 255; i++) addresses.push(prefix + i);
  for (let i = 0; i < addresses.length; i += 32) {
    const batch = addresses.slice(i, i + 32);
    const results = await Promise.all(batch.map((a) => swarmFetch(a, 3000).then((info) => (info && info.ASICModel ? { address: a, info } : null))));
    results.forEach((r) => r && found.push(r));
  }
  for (const r of found) {
    if (swarm.includes(r.address) || swarmKnown(r.info)) continue;
    swarm.push(r.address);
    swarmLast.push(r);
  }
  swarmSave();
  button.disabled = false;
  showToast("success", found.length + " device(s) found");
  swarmRefresh();
}
function hashSuffix(ghs) {
  const units = [" H/s", " Kh/s", " Mh/s", " Gh/s", " Th/s", " Ph/s", " Eh/s"];
  if (!(ghs > 0)) return "0 H/s";
  let v = ghs * 1e9, u = 0;
  while (v >= 1000 && u < units.length - 1) { v /= 1000; u++; }
  return v.toFixed(v < 10 ? 2 : v < 100 ? 1 : 0) + units[u];
}
function diffSuffix(d) {
  const s = ["", " K", " M", " G", " T", " P", " E"];
  if (!(d >= 1000)) return String(Math.floor(d || 0));
  let u = 0;
  while (d >= 1000 && u < s.length - 1) { d /= 1000; u++; }
  return d.toFixed(2) + s[u];
}
function escapeHtml(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}
async function swarmPost(address, action) {
  try {
    const r = await fetch("http://" + address + "/api/system/" + action, { method: "POST" });
    const body = await r.json().catch(() => ({}));
    showToast(r.ok ? "success" : "error", body.message || action);
  } catch (_) {
    showToast("error", "Failed to reach " + address);
  }
  setTimeout(swarmRefresh, 1000);
}
async function swarmRefresh() {
  const button = document.getElementById("swarm-refresh");
  if (button) button.textContent = "Refreshing...";
  const fetched = await Promise.all(swarm.map((a) => swarmFetch(a, 5000).then((info) => ({ address: a, info }))));
  // a device listed under two addresses keeps the first
  swarmLast = [];
  const twice = [];
  for (const r of fetched) {
    if (r.info && swarmKnown(r.info)) twice.push(r.address);
    else swarmLast.push(r);
  }
  if (twice.length) {
    swarm = swarm.filter((a) => !twice.includes(a));
    swarmSave();
  }
  swarmCountdown = swarmRefreshTime;
  swarmRender();
}
// once a second: the countdown to the next refresh, on the Refresh button
function swarmTick() {
  swarmCountdown--;
  if (swarmCountdown <= 0) {
    swarmCountdown = swarmRefreshTime;
    swarmRefresh();
    return;
  }
  const button = document.getElementById("swarm-refresh");
  if (button) button.textContent = "Refresh " + swarmCountdown + "s";
}
function swarmSetRefresh(input) {
  swarmRefreshTime = Number(input.value) || 30;
  swarmCountdown = Math.min(swarmCountdown, swarmRefreshTime);
  document.getElementById("swarm-refresh-time").textContent = swarmRefreshTime + " s";
  try { localStorage.setItem(SWARM_REFRESH_TIME_KEY, String(swarmRefreshTime)); } catch (_) {}
}
function swarmView(grid) {
  swarmGrid = grid;
  try { localStorage.setItem(SWARM_GRID_VIEW_KEY, String(grid)); } catch (_) {}
  swarmRender();
}
// "3 hours", "2 days": the largest unit of a duration
function swarmAgo(seconds) {
  const units = [["year", 31536000], ["month", 2592000], ["week", 604800], ["day", 86400], ["hour", 3600], ["minute", 60]];
  for (const [name, size] of units) {
    const n = Math.floor((seconds || 0) / size);
    if (n >= 1) return n + " " + name + (n > 1 ? "s" : "");
  }
  return Math.floor(seconds || 0) + " seconds";
}
// a device that answers, mining and hashing: the totals count only those
function swarmHashing(info) {
  return !!info && !info.miningPaused && info.hashRate > 0;
}
function swarmNotes(info) {
  const notes = [];
  if (info.miningPaused) notes.push("Paused");
  if (info.overheat_mode) notes.push("Overheated");
  if (info.isUsingFallbackStratum) notes.push("Fallback Pool");
  if (info.showNewBlock) notes.push("Block found");
  return notes;
}
function swarmButtons(address, info) {
  const a = escapeHtml(address);
  if (!info) return '<button class="btn btn-secondary" onclick="swarmRemove(\'' + a + "')\">Remove</button>";
  return '<button class="btn btn-secondary" onclick="swarmEdit(\'' + a + "')\">Edit</button>" +
    '<button class="btn btn-secondary" onclick="swarmPost(\'' + a + "', '" + (info.miningPaused ? "resume" : "pause") + "')\">" + (info.miningPaused ? "Resume" : "Pause") + "</button>" +
    '<button class="btn btn-secondary" onclick="if(confirm(\'Restart ' + escapeHtml(info.hostname || address) + "?'))swarmPost('" + a + "', 'restart')\">Restart</button>" +
    '<button class="btn btn-secondary" onclick="swarmPost(\'' + a + "', 'identify')\">Identify</button>" +
    '<button class="btn btn-secondary" onclick="swarmRemove(\'' + a + "')\">Remove</button>";
}
function swarmRow(address, info) {
  if (!info) {
    return '<tr class="not-hashing"><td>' + escapeHtml(address) + '</td><td colspan="8" class="muted">Offline</td><td class="buttons" style="margin:0">' + swarmButtons(address, null) + "</td></tr>";
  }
  const temps = [info.temp, info.temp2, info.vrTemp].filter((t) => t > 0).map((t) => t.toFixed(1)).join(" / ");
  const notes = swarmNotes(info);
  const here = address === location.host ? " ★" : "";
  return (
    "<tr" + (swarmHashing(info) ? "" : ' class="not-hashing"') + "><td>" + swarmDot(info.swarmColor) + "<a href=\"http://" + escapeHtml(address) + '/" target="_blank">' + escapeHtml(info.hostname || address) + "</a>" + here +
    '<div class="muted">' + escapeHtml(info.ipv4 || address) + " • " + escapeHtml(info.version || "") + "</div>" +
    (notes.length ? '<div class="yellow">' + escapeHtml(notes.join(", ")) + "</div>" : "") + "</td>" +
    "<td>" + hashSuffix(info.hashRate) + "</td>" +
    "<td>" + (info.sharesAccepted || 0) + ' <span class="muted">/</span> <span class="red">' + (info.sharesRejected || 0) + "</span></td>" +
    "<td>" + diffSuffix(info.bestSessionDiff) + ' <span class="muted">/</span> ' + diffSuffix(info.bestDiff) + "</td>" +
    "<td>" + Math.floor((info.uptimeSeconds || 0) / 3600) + "h</td>" +
    "<td>" + (info.power || 0).toFixed(1) + " W</td>" +
    "<td>" + (temps || "--") + " °C</td>" +
    "<td>" + diffSuffix(info.poolDifficulty) + "</td>" +
    "<td>" + escapeHtml(info.ASICModel || "") + "</td>" +
    '<td class="buttons" style="margin:0">' + swarmButtons(address, info) + "</td></tr>"
  );
}
// a temperature, red and bold above `hot`
function swarmTemp(t, hot, title) {
  return '<span title="' + title + '"' + (t > hot ? ' class="red bold"' : "") + ">" + t.toFixed(1) + " °C</span>";
}
function swarmCard(address, info) {
  if (!info) {
    return '<div class="card swarm-card not-hashing"><div><div>' + escapeHtml(address) + '</div><div class="muted">Offline</div>' +
      '<div class="buttons">' + swarmButtons(address, null) + "</div></div></div>";
  }
  const notes = swarmNotes(info);
  const here = address === location.host ? ' <span class="yellow" title="This device">★</span>' : "";
  const temps = [];
  if (info.vrTemp) temps.push(swarmTemp(info.vrTemp, 105, "Voltage Regulator Temperature"));
  if (info.temp2 > 0) temps.push(swarmTemp(info.temp2, 70, "ASIC Temperature 2"));
  temps.push(info.temp > 0 ? swarmTemp(info.temp, 70, "ASIC Temperature") : "--");
  return (
    '<div class="card swarm-card' + (swarmHashing(info) ? "" : " not-hashing") + '"><div class="swarm-card-left">' +
    '<div><a href="http://' + escapeHtml(address) + '/" target="_blank" title="Hostname">' + escapeHtml(info.hostname || address) + "</a> " +
    swarmDot(info.swarmColor) + here + "</div>" +
    '<div class="muted swarm-small">' + escapeHtml(info.ipv4 || address) + "</div>" +
    '<div class="muted swarm-small" title="Version">' + escapeHtml(info.version || "") + "</div>" +
    '<div class="muted swarm-small" title="Uptime">' + swarmAgo(info.uptimeSeconds) + "</div>" +
    (notes.length ? '<div class="yellow swarm-small">' + escapeHtml(notes.join(", ")) + "</div>" : "") +
    '<div class="buttons">' + swarmButtons(address, info) + "</div></div>" +
    '<div class="swarm-card-right">' +
    '<div class="big-ish" title="Hashrate">' + hashSuffix(info.hashRate) + "</div>" +
    '<div><span class="muted" title="Shares Rejected">' + (info.sharesRejected || 0) + '</span> <b title="Shares Accepted">' + (info.sharesAccepted || 0) + "</b></div>" +
    '<div class="swarm-small"><span class="muted" title="Best Session Diff">' + diffSuffix(info.bestSessionDiff) + '</span> <b title="Best Diff">' + diffSuffix(info.bestDiff) + "</b></div>" +
    "<div>" + temps.join(" ") + "</div>" +
    '<div class="swarm-small" title="Power"><b>' + (info.power || 0).toFixed(1) + " W</b></div>" +
    '<div class="swarm-small" title="Pool Diff">' + diffSuffix(info.poolDifficulty) + "</div>" +
    "</div></div>"
  );
}
function swarmRender() {
  let hashrate = 0, power = 0, best = 0;
  const states = { hashing: 0, idle: 0, paused: 0, offline: 0 };
  const filter = (document.getElementById("swarm-filter") || {}).value || "";
  const shown = swarmLast
    .filter(({ address, info }) => !filter || address.includes(filter) || (info && (info.hostname || "").includes(filter)))
    .sort(swarmCompare);
  shown.forEach(({ info }) => {
    if (!info) {
      states.offline++;
      return;
    }
    best = Math.max(best, info.bestDiff || 0);
    if (info.miningPaused) states.paused++;
    else if (!swarmHashing(info)) states.idle++;
    else {
      states.hashing++;
      hashrate += info.hashRate || 0;
      power += info.power || 0;
    }
  });
  document.querySelectorAll("#swarm th.sortable").forEach((th) => {
    th.classList.toggle("asc", th.dataset.sort === swarmSort.sortField && swarmSort.sortDirection === "asc");
    th.classList.toggle("desc", th.dataset.sort === swarmSort.sortField && swarmSort.sortDirection === "desc");
  });
  document.getElementById("swarm-total-devices").textContent = shown.length;
  const lines = [];
  if (states.hashing < shown.length) lines.push(["green", states.hashing, "hashing"]);
  if (states.idle) lines.push(["orange", states.idle, "idle"]);
  if (states.paused) lines.push(["yellow", states.paused, "paused"]);
  if (states.offline) lines.push(["red", states.offline, "offline"]);
  document.getElementById("swarm-device-states").innerHTML = lines
    .map(([color, n, state]) => '<div><span class="' + color + '">' + n + '</span> <span class="muted">' + state + "</span></div>")
    .join("");
  document.getElementById("swarm-total-hashrate").textContent = hashSuffix(hashrate);
  document.getElementById("swarm-total-power").textContent = power.toFixed(1) + " W";
  document.getElementById("swarm-best").textContent = diffSuffix(best);
  const empty = "Scan your network for devices or add a device manually by using its address (IP or .local hostname).";
  document.getElementById("swarm-list").classList.toggle("hidden", swarmGrid);
  document.getElementById("swarm-grid").classList.toggle("hidden", !swarmGrid);
  document.getElementById("swarm-view-list").classList.toggle("active", !swarmGrid);
  document.getElementById("swarm-view-grid").classList.toggle("active", swarmGrid);
  if (swarmGrid) {
    document.getElementById("swarm-grid").innerHTML =
      shown.map(({ address, info }) => swarmCard(address, info)).join("") || '<div class="card muted">' + empty + "</div>";
  } else {
    document.getElementById("swarm-rows").innerHTML =
      shown.map(({ address, info }) => swarmRow(address, info)).join("") || '<tr><td colspan="10" class="muted">' + empty + "</td></tr>";
  }
  const button = document.getElementById("swarm-refresh");
  if (button) button.textContent = "Refresh " + swarmCountdown + "s";
}

// Releases on GitHub, looked up from the browser after a privacy warning.
const GITHUB_WARNING_KEY = "ignoreGithubWarning";
let githubPending = null;
function githubAccess(action) {
  let ignore = false;
  try { ignore = localStorage.getItem(GITHUB_WARNING_KEY) === "true"; } catch (_) {}
  if (ignore) { action(); return; }
  githubPending = action;
  document.getElementById("github-modal").classList.remove("hidden");
}
function githubContinue() {
  if (document.getElementById("github-ignore").checked) {
    try { localStorage.setItem(GITHUB_WARNING_KEY, "true"); } catch (_) {}
  }
  document.getElementById("github-modal").classList.add("hidden");
  const action = githubPending;
  githubPending = null;
  if (action) action();
}
function githubCancel() {
  githubPending = null;
  document.getElementById("github-modal").classList.add("hidden");
}
function githubLink(url, text) {
  return "<a href='" + escapeHtml(url) + "' target='_blank' rel='noopener'>" + escapeHtml(text) + "</a>";
}
async function checkRelease() {
  const box = document.getElementById("github");
  const out = document.getElementById("release");
  out.textContent = "Checking...";
  try {
    const r = await fetch("https://api.github.com/repos/" + box.dataset.repo + "/releases");
    if (!r.ok) throw new Error("HTTP " + r.status);
    const releases = (await r.json()).filter((release) => !release.prerelease);
    if (!releases.length) {
      out.innerHTML = "<p class='muted'>No release published yet.</p>";
      return;
    }
    const latest = releases[0];
    const asset = (latest.assets || []).find((a) => a.name === box.dataset.asset);
    const name = latest.name || latest.tag_name;
    // the device downloads a newer release itself, when its build can
    const update = asset && box.dataset.download === "1" && isNewerVersion(latest.tag_name, box.dataset.version)
      ? " <button class='btn btn-small' data-ota data-tag='" + escapeHtml(latest.tag_name) + "' data-name='" +
        escapeHtml(name) + "' onclick='updateFromRelease(this)'>Update</button>"
      : "";
    out.innerHTML =
      "<p>" + githubLink(latest.html_url, name) + "</p>" +
      (asset
        ? "<p>" + githubLink(asset.browser_download_url, asset.name) + update + "</p>"
        : "<p class='text-warn'>Firmware binary is not yet available for this release. Please check back shortly.</p>") +
      "<details><summary>Release Notes</summary><pre class='notes'>" + escapeHtml(latest.body || "") + "</pre></details>";
    otaLockApply();
  } catch (e) {
    out.textContent = "Could not look up the releases: " + e.message;
  }
}
// The numbers of a version or a tag ("v0.3.0", "0.3.0-rc1": [0, 3, 0]); null without them.
function versionNumbers(version) {
  const m = /^v?(\d+)\.(\d+)\.(\d+)/.exec(version || "");
  return m ? m.slice(1).map(Number) : null;
}
function compareVersions(a, b) {
  const x = versionNumbers(a), y = versionNumbers(b);
  if (!x || !y) return null;
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] - y[i];
  return 0;
}
function isNewerVersion(tag, current) {
  const order = compareVersions(tag, current);
  return order !== null && order > 0;
}
// Update: the device downloads the release's firmware from github.com itself, installs it and
// restarts; the page follows it through /api/system/info.
async function updateFromRelease(button) {
  const box = document.getElementById("github");
  if (!confirm("Update to " + button.dataset.name + "? The device downloads " + box.dataset.asset +
      " from github.com itself, installs it and restarts.")) return;
  button.disabled = true;
  const modal = document.getElementById("update-modal");
  document.getElementById("update-text").textContent = "Starting...";
  document.getElementById("update-bar").style.width = "0";
  modal.classList.remove("hidden");
  try {
    const r = await fetch("/api/system/OTA/github", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ tag: button.dataset.tag }),
    });
    const answer = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(answer.message || "HTTP " + r.status);
  } catch (e) {
    modal.classList.add("hidden");
    button.disabled = false;
    showToast("error", "Update failed: " + e.message);
    return;
  }
  followDownload(button);
}
// `uptime`: the device's uptime at the last answer, which a restart brings down.
function followDownload(button, uptime) {
  setTimeout(async () => {
    let info;
    try {
      const r = await fetch("/api/system/info", { cache: "no-store" });
      if (!r.ok) throw new Error("HTTP " + r.status);
      info = await r.json();
    } catch (_) {
      // restarting, or a request lost: asked again
      followDownload(button, uptime);
      return;
    }
    const text = document.getElementById("update-text");
    const bar = document.getElementById("update-bar");
    const restarted = uptime !== undefined && info.uptimeSeconds < uptime;
    if (info.firmwareUpdateStatus === "Rebooting..." ||
        (restarted && compareVersions(info.version, button.dataset.tag) === 0)) {
      text.textContent = "Firmware updated. The page will reload when the device comes back online.";
      bar.style.width = "100%";
      waitForDevice();
      return;
    }
    if (info.isFirmwareUpdate && !restarted) {
      text.textContent = info.firmwareUpdateStatus || "Starting...";
      bar.style.width = (info.firmwareUpdatePercent || 0) + "%";
      followDownload(button, info.uptimeSeconds);
      return;
    }
    document.getElementById("update-modal").classList.add("hidden");
    button.disabled = false;
    showToast("error", "Update failed: " + (restarted
      ? "the device restarted before the update was installed"
      : info.firmwareUpdateStatus || "unknown error"));
  }, 1000);
}
// The release of `version`, tagged with or without a leading "v"; null when there is none.
async function releaseOf(repo, version) {
  for (const tag of [version, "v" + version]) {
    const r = await fetch("https://api.github.com/repos/" + repo + "/releases/tags/" + encodeURIComponent(tag));
    if (r.ok) return r.json();
    if (r.status !== 404) throw new Error("HTTP " + r.status);
  }
  return null;
}
async function verifyFirmware() {
  const box = document.getElementById("github");
  const out = document.getElementById("verify");
  const button = document.getElementById("verify-button");
  button.disabled = true;
  out.textContent = "Computing checksum...";
  try {
    const r = await fetch("/api/system/firmware/checksum");
    if (!r.ok) throw new Error(await r.text());
    const device = await r.json();
    const release = await releaseOf(box.dataset.repo, device.version);
    const sums = "<div class='mono'><span class='muted'>Device (" + escapeHtml(device.partition) + "):</span> " + escapeHtml(device.sha256) + "</div>";
    if (!release) {
      out.innerHTML = "<p class='text-warn'>No official release found for " + escapeHtml(device.version) +
        ". This is likely a development or custom build.</p>" + sums;
      return;
    }
    const asset = (release.assets || []).find((a) => a.name === box.dataset.asset);
    const digest = asset && asset.digest;
    if (!digest || !digest.startsWith("sha256:")) {
      out.innerHTML = "<p class='text-warn'>The " + escapeHtml(device.version) + " release does not provide a checksum for " +
        escapeHtml(box.dataset.asset) + ".</p>" + sums;
      return;
    }
    const official = digest.substring("sha256:".length).toLowerCase();
    const match = official === device.sha256.toLowerCase();
    out.innerHTML = (match
      ? "<p class='text-ok'>&#10004; Matches the official " + githubLink(release.html_url, device.version) + " release</p>"
      : "<p class='text-error'>&#10008; Does not match the official " + githubLink(release.html_url, device.version) + " release</p>") +
      sums + "<div class='mono'><span class='muted'>Release:</span> " + escapeHtml(official) + "</div>";
  } catch (e) {
    out.textContent = "Verification failed: " + e.message;
  } finally {
    button.disabled = false;
  }
}

// Swarm sorting, family colours and the edit modal.
let swarmLast = [];
function swarmSortBy(th) {
  const field = th.dataset.sort;
  swarmSort = swarmSort.sortField === field
    ? { sortField: field, sortDirection: swarmSort.sortDirection === "asc" ? "desc" : "asc" }
    : { sortField: field, sortDirection: "asc" };
  try { localStorage.setItem(SWARM_SORTING_KEY, JSON.stringify(swarmSort)); } catch (_) {}
  swarmRender();
}
function isIpAddress(s) {
  return /^\d{1,3}(\.\d{1,3}){3}$/.test(s);
}
// Devices in the chosen order: IP addresses by number before names, offline devices last.
function swarmCompare(a, b) {
  if (!a.info || !b.info) return (a.info ? 0 : 1) - (b.info ? 0 : 1);
  const field = swarmSort.sortField;
  let comparison = 0;
  if (field === "address" || field === "hostname") {
    const av = field === "address" ? a.address : (a.info.hostname || a.address);
    const bv = field === "address" ? b.address : (b.info.hostname || b.address);
    if (isIpAddress(av) && isIpAddress(bv)) {
      const ao = av.split(".").map(Number), bo = bv.split(".").map(Number);
      for (let i = 0; i < 4 && !comparison; i++) comparison = ao[i] - bo[i];
    } else if (isIpAddress(av) !== isIpAddress(bv)) {
      comparison = isIpAddress(av) ? -1 : 1;
    } else {
      comparison = av.localeCompare(bv, undefined, { numeric: true });
    }
  } else {
    const av = a.info[field], bv = b.info[field];
    comparison = typeof av === "string" || typeof bv === "string"
      ? String(av || "").localeCompare(String(bv || ""), undefined, { numeric: true })
      : (av || 0) - (bv || 0);
  }
  return swarmSort.sortDirection === "asc" ? comparison : -comparison;
}
function swarmDot(color) {
  const safe = /^[a-zA-Z]+$|^#[0-9a-fA-F]{3,8}$/.test(color || "") ? color : "gray";
  return '<span class="family-dot" style="background:' + safe + '"></span>';
}
let swarmEditing = null;
async function swarmEdit(address) {
  const entry = swarmLast.find((r) => r.address === address);
  const info = entry && entry.info;
  if (!info) return;
  swarmEditing = address;
  document.getElementById("swarm-edit-title").textContent = "Edit " + (info.hostname || address);
  document.getElementById("se-frequency").value = info.frequency ?? "";
  document.getElementById("se-voltage").value = info.coreVoltage ?? "";
  document.getElementById("se-autofan").checked = !!info.autofanspeed;
  document.getElementById("se-temptarget").value = info.temptarget ?? "";
  document.getElementById("se-minfan").value = info.minFanSpeed ?? "";
  document.getElementById("se-fanspeed").value = info.manualFanSpeed ?? "";
  // a select set to the device's value, which gets an option of its own when the list lacks it
  const choose = (id, value) => {
    const select = document.getElementById(id);
    if (value === undefined || value === null) return;
    const text = String(value);
    if (![...select.options].some((o) => o.value === text)) select.add(new Option(text, text));
    select.value = text;
  };
  choose("se-display", info.display);
  choose("se-rotation", info.rotation);
  choose("se-timeout", info.displayTimeout);
  choose("se-stats", info.statsFrequency);
  document.getElementById("se-invert").checked = !!info.invertscreen;
  document.getElementById("se-overheat").checked = !!info.overheat_mode;
  document.getElementById("se-overheat-row").classList.toggle("hidden", !info.overheat_mode);
  const options = (list, values) => {
    document.getElementById(list).innerHTML = (values || []).map((v) => '<option value="' + Number(v) + '">').join("");
  };
  options("se-frequencies", []);
  options("se-voltages", []);
  document.getElementById("swarm-edit").classList.remove("hidden");
  try {
    const r = await fetch("http://" + address + "/api/system/asic", { cache: "no-store" });
    if (r.ok) {
      const asic = await r.json();
      options("se-frequencies", asic.frequencyOptions);
      options("se-voltages", asic.voltageOptions);
    }
  } catch (_) {}
}
function swarmEditClose() {
  swarmEditing = null;
  document.getElementById("swarm-edit").classList.add("hidden");
}
async function swarmEditSave(event) {
  event.preventDefault();
  const address = swarmEditing;
  if (!address) return;
  const number = (id) => Number(document.getElementById(id).value);
  const body = {
    frequency: number("se-frequency"),
    coreVoltage: number("se-voltage"),
    autofanspeed: document.getElementById("se-autofan").checked ? 1 : 0,
    temptarget: number("se-temptarget"),
    minFanSpeed: number("se-minfan"),
    manualFanSpeed: number("se-fanspeed"),
    display: document.getElementById("se-display").value,
    rotation: number("se-rotation"),
    displayTimeout: number("se-timeout"),
    invertscreen: document.getElementById("se-invert").checked ? 1 : 0,
    statsFrequency: number("se-stats"),
  };
  // overheat mode can only be cleared
  if (!document.getElementById("se-overheat-row").classList.contains("hidden") && !document.getElementById("se-overheat").checked) {
    body.overheat_mode = 0;
  }
  try {
    const r = await fetch("http://" + address + "/api/system", {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    if (!r.ok) throw new Error((await r.text()) || "HTTP " + r.status);
    showToast("success", "Saved settings of " + address);
    swarmEditClose();
    setTimeout(swarmRefresh, 1000);
  } catch (e) {
    showToast("error", "Saving the settings of " + address + " failed: " + e.message);
  }
}

// Sensitive data (addresses, network names), hidden until shown; the choice is kept.
function toggleSensitiveData() {
  const hidden = document.body.classList.toggle("sensitive-data-hidden");
  try { localStorage.setItem("SENSITIVE_DATA_HIDDEN", hidden ? "true" : "false"); } catch (_) {}
}

// Confetti while the dashboard shows a found block.
let confettiTimer = null;
function confettiUpdate() {
  const found = !!document.querySelector(".block-found");
  if (found && !confettiTimer) {
    const box = document.createElement("div");
    box.className = "confetti-container";
    document.body.appendChild(box);
    const colors = ["#fce18a", "#ff726d", "#b48def", "#f4306d"];
    const speeds = ["slow", "medium", "fast"];
    confettiTimer = setInterval(() => {
      const piece = document.createElement("div");
      const size = (Math.floor(Math.random() * 3) + 7) + "px";
      piece.className = "confetti confetti--" + speeds[Math.floor(Math.random() * speeds.length)];
      piece.style.left = Math.floor(Math.random() * box.offsetWidth) + "px";
      piece.style.width = size;
      piece.style.height = size;
      piece.style.backgroundColor = colors[Math.floor(Math.random() * colors.length)];
      box.appendChild(piece);
      setTimeout(() => piece.remove(), 3000);
    }, 25);
  } else if (!found && confettiTimer) {
    clearInterval(confettiTimer);
    confettiTimer = null;
    document.querySelectorAll(".confetti-container").forEach((box) => box.remove());
  }
}
document.addEventListener("DOMContentLoaded", confettiUpdate);
document.addEventListener("htmx:afterSettle", confettiUpdate);

// The dashboard chart: one unit group per axis, from the statistics history when it is enabled,
// else from the live values polled meanwhile.
const CHART_LABELS = {
  hashrate: "Hashrate", hashrate_1m: "Hashrate 1m", hashrate_10m: "Hashrate 10m", hashrate_1h: "Hashrate 1h",
  asicTemp: "ASIC Temp", asicTemp2: "ASIC Temp 2", errorPercentage: "Error %", vrTemp: "VR Temp",
  asicVoltage: "ASIC Voltage", voltage: "Voltage", power: "Power", current: "Current", fanSpeed: "Fan Speed",
  fanRpm: "Fan RPM", fan2Rpm: "Fan 2 RPM", wifiRssi: "Wi-Fi RSSI", freeHeap: "Free Heap",
  responseTimeMin: "Response Time Min", responseTimeMax: "Response Time Max",
};
const CHART_UNITS = [
  { name: "Hashrate (H/s)", value: "hashrate", labels: ["hashrate", "hashrate_1m", "hashrate_10m", "hashrate_1h"] },
  { name: "Temperature (°C)", value: "temperature", labels: ["asicTemp", "asicTemp2", "vrTemp"] },
  { name: "Voltage (V)", value: "voltage", labels: ["asicVoltage", "voltage"] },
  { name: "Power (W)", value: "power", labels: ["power"] },
  { name: "Current (A)", value: "current", labels: ["current"] },
  { name: "Fan Speed (RPM)", value: "rpm", labels: ["fanRpm", "fan2Rpm"] },
  { name: "Percentage (%)", value: "percentage", labels: ["fanSpeed", "errorPercentage"] },
  { name: "Wi-Fi RSSI (dBm)", value: "rssi", labels: ["wifiRssi"] },
  { name: "Free Heap (Bytes)", value: "heap", labels: ["freeHeap"] },
  { name: "Response Time (ms)", value: "time", labels: ["responseTimeMin", "responseTimeMax"] },
  { name: "None", value: "none", labels: [] },
];
// The live value of each series in the info document, and its divisor to the chart's unit.
const CHART_INFO = {
  hashrate: ["hashRate"], hashrate_1m: ["hashRate_1m"], hashrate_10m: ["hashRate_10m"], hashrate_1h: ["hashRate_1h"],
  errorPercentage: ["errorPercentage"], asicTemp: ["temp"], asicTemp2: ["temp2"], vrTemp: ["vrTemp"],
  asicVoltage: ["coreVoltageActual", 1000], voltage: ["voltage", 1000], power: ["power"], current: ["current", 1000],
  fanSpeed: ["fanspeed"], fanRpm: ["fanrpm"], fan2Rpm: ["fan2rpm"], wifiRssi: ["wifiRSSI"], freeHeap: ["freeHeap"],
  responseTimeMin: ["responseTime"], responseTimeMax: ["responseTime"],
};
// The info document gives 0 for a sensor the board lacks: no point then, so that its series is not
// offered.
const CHART_ZERO_IS_ABSENT = new Set(["asicTemp2", "vrTemp", "fan2Rpm"]);
const CHART_POINTS = 720;
let chart = null;

function chartStored(key, fallback) {
  try { return JSON.parse(localStorage.getItem(key) || "null") || fallback; } catch (_) { return fallback; }
}
function chartStore(key, value) {
  try { localStorage.setItem(key, JSON.stringify(value)); } catch (_) {}
}
function chartInit() {
  const box = document.getElementById("chart");
  if (!box) return;
  const units = chartStored("HOME_CHART_DATA_SOURCES", {});
  chart = {
    box, live: [], stats: null,
    y1: units.chartY1Unit || "hashrate", y2: units.chartY2Unit || "temperature",
    hidden: chartStored("HOME_CHART_HIDDEN_SENSORS", {}),
  };
  for (const [id, axis] of [["chart-y1", "y1"], ["chart-y2", "y2"]]) {
    const select = document.getElementById(id);
    select.innerHTML = CHART_UNITS.map((u) => "<option value='" + u.value + "'>" + escapeHtml(u.name) + "</option>").join("");
    select.value = chart[axis];
    select.onchange = () => {
      chart[axis] = select.value;
      chartStore("HOME_CHART_DATA_SOURCES", { chartY1Unit: chart.y1, chartY2Unit: chart.y2 });
      chartDraw();
    };
  }
  const svg = document.getElementById("chart-svg");
  svg.addEventListener("mousemove", chartHover);
  svg.addEventListener("mouseleave", () => { document.getElementById("chart-tip").classList.add("hidden"); chartDraw(); });
  chartPoll();
  setInterval(chartPoll, 5000);
  window.addEventListener("resize", chartDraw);
}
async function chartPoll() {
  try {
    const info = await (await fetch("/api/system/info", { cache: "no-store" })).json();
    chart.info = info;
    const point = { t: Date.now() };
    for (const [label, [key, div]] of Object.entries(CHART_INFO)) {
      const v = info[key];
      const absent = typeof v !== "number" || (v === 0 && CHART_ZERO_IS_ABSENT.has(label));
      point[label] = absent ? null : v / (div || 1);
    }
    chart.live.push(point);
    if (chart.live.length > CHART_POINTS) chart.live.shift();
    if (info.statsFrequency > 0) {
      const r = await fetch("/api/system/statistics", { cache: "no-store" });
      const data = await r.json();
      const now = Date.now();
      chart.stats = (data.statistics || []).map((row) => {
        const point = { t: now - (data.currentTimestamp - row[row.length - 1]) };
        data.labels.forEach((label, i) => {
          if (label === "timestamp") return;
          const div = (CHART_INFO[label] || [])[1] || 1;
          point[label] = row[i] === null ? null : row[i] / div;
        });
        return point;
      });
    } else {
      chart.stats = null;
    }
  } catch (_) {}
  chartDraw();
}
function chartLabels(unit) {
  const group = CHART_UNITS.find((u) => u.value === unit) || CHART_UNITS[CHART_UNITS.length - 1];
  const points = chart.stats || chart.live;
  // series with at least one value only: a board without a second fan has no Fan 2 RPM
  return group.labels.filter((label) => points.some((p) => p[label] !== null && p[label] !== undefined));
}
function chartFormat(label, v) {
  if (v === null || v === undefined) return "--";
  if (label.startsWith("hashrate")) return hashSuffix(v);
  if (label === "freeHeap") return (v / 1024).toFixed(1) + " KiB";
  const units = { asicTemp: " °C", asicTemp2: " °C", vrTemp: " °C", asicVoltage: " V", voltage: " V", power: " W",
    current: " A", fanSpeed: " %", errorPercentage: " %", fanRpm: " rpm", fan2Rpm: " rpm", wifiRssi: " dBm",
    responseTimeMin: " ms", responseTimeMax: " ms" };
  const digits = { errorPercentage: 2, asicVoltage: 2, fanRpm: 0, fan2Rpm: 0, wifiRssi: 0 };
  return v.toFixed(digits[label] ?? 1) + (units[label] || "");
}
function chartDraw(hoverIndex) {
  if (!chart) return;
  const svg = document.getElementById("chart-svg");
  const points = chart.stats || chart.live;
  const W = Math.max(chart.box.clientWidth - 40, 300), H = 300, L = 70, R = 70, T = 10, B = 25;
  svg.setAttribute("viewBox", "0 0 " + W + " " + H);
  const axes = [["y1", chartLabels(chart.y1)], ["y2", chartLabels(chart.y2)]];
  const legend = [];
  if (points.length < 2) {
    svg.innerHTML = "<text class='axis-text' x='" + L + "' y='" + H / 2 + "'>Collecting data…</text>";
    document.getElementById("chart-legend").innerHTML = "";
    return;
  }
  const t0 = points[0].t, t1 = Math.max(points[points.length - 1].t, t0 + 1);
  const x = (t) => L + (t - t0) / (t1 - t0) * (W - L - R);
  let out = "";
  for (let i = 0; i <= 4; i++) {
    const gy = T + i / 4 * (H - T - B);
    out += "<line class='grid-line' x1='" + L + "' x2='" + (W - R) + "' y1='" + gy + "' y2='" + gy + "'/>";
  }
  axes.forEach(([axis, labels], a) => {
    const shown = labels.filter((l) => !chart.hidden[l]);
    let lo = Infinity, hi = -Infinity;
    for (const p of points) for (const l of shown) if (p[l] !== null && p[l] !== undefined) { lo = Math.min(lo, p[l]); hi = Math.max(hi, p[l]); }
    if (axis === "y1" && chart.y1 === "hashrate" && chart.info) hi = Math.max(hi, chart.info.expectedHashrate || 0);
    if (!isFinite(lo)) { lo = 0; hi = 1; }
    lo = lo >= 0 ? 0 : lo * 1.1;
    hi = hi <= lo ? lo + 1 : hi * 1.1;
    const y = (v) => T + (1 - (v - lo) / (hi - lo)) * (H - T - B);
    for (let i = 0; i <= 4; i++) {
      const v = hi - i / 4 * (hi - lo), gy = T + i / 4 * (H - T - B) + 4;
      const text = shown.length ? chartFormat(shown[0], v).replace(" ", " ") : "";
      out += a === 0
        ? "<text class='axis-text' x='" + (L - 6) + "' y='" + gy + "' text-anchor='end'>" + escapeHtml(text) + "</text>"
        : "<text class='axis-text' x='" + (W - R + 6) + "' y='" + gy + "'>" + escapeHtml(text) + "</text>";
    }
    labels.forEach((label, n) => {
      const cls = axis + " s" + n;
      legend.push("<label class='legend-item " + cls + "'><input type='checkbox' " + (chart.hidden[label] ? "" : "checked") +
        " onchange='chartToggle(\"" + label + "\")'>" + escapeHtml(CHART_LABELS[label]) + "</label>");
      if (chart.hidden[label]) return;
      let d = "";
      for (const p of points) {
        const v = p[label];
        if (v === null || v === undefined) continue;
        d += (d ? "L" : "M") + x(p.t).toFixed(1) + "," + y(v).toFixed(1);
      }
      if (!d) return;
      if (a === 0 && n === 0) {
        out += "<path class='y1-fill' d='" + d + "L" + x(t1).toFixed(1) + "," + (H - B) + "L" + x(t0).toFixed(1) + "," + (H - B) + "Z'/>";
      }
      out += "<path class='" + cls + "' d='" + d + "'/>";
    });
  });
  const span = Math.round((t1 - t0) / 1000);
  out += "<text class='axis-text' x='" + L + "' y='" + (H - 6) + "'>-" + chartAgo(span) + "</text>" +
    "<text class='axis-text' x='" + (W - R) + "' y='" + (H - 6) + "' text-anchor='end'>now</text>";
  if (hoverIndex !== undefined) {
    const hx = x(points[hoverIndex].t);
    out += "<line class='hover-line' x1='" + hx + "' x2='" + hx + "' y1='" + T + "' y2='" + (H - B) + "'/>";
  }
  svg.innerHTML = out;
  document.getElementById("chart-legend").innerHTML = legend.join("");
}
function chartAgo(s) {
  if (s < 120) return s + " s";
  if (s < 7200) return Math.round(s / 60) + " min";
  return Math.round(s / 3600) + " h";
}
function chartToggle(label) {
  chart.hidden[label] = !chart.hidden[label];
  chartStore("HOME_CHART_HIDDEN_SENSORS", chart.hidden);
  chartDraw();
}
function chartHover(event) {
  const points = chart.stats || chart.live;
  if (points.length < 2) return;
  const svg = document.getElementById("chart-svg");
  const box = svg.getBoundingClientRect();
  const W = svg.viewBox.baseVal.width, L = 70, R = 70;
  const vx = (event.clientX - box.left) / box.width * W;
  const t0 = points[0].t, t1 = Math.max(points[points.length - 1].t, t0 + 1);
  const t = t0 + (vx - L) / (W - L - R) * (t1 - t0);
  let index = 0;
  points.forEach((p, i) => { if (Math.abs(p.t - t) < Math.abs(points[index].t - t)) index = i; });
  const p = points[index];
  const rows = [chartLabels(chart.y1), chartLabels(chart.y2)].flat().filter((l) => !chart.hidden[l])
    .map((l) => "<div><span>" + escapeHtml(CHART_LABELS[l]) + "</span><b>" + escapeHtml(chartFormat(l, p[l])) + "</b></div>");
  const tip = document.getElementById("chart-tip");
  tip.innerHTML = "<div class='muted'>" + new Date(p.t).toLocaleTimeString() + "</div>" + rows.join("");
  tip.classList.remove("hidden");
  const left = event.clientX - chart.box.getBoundingClientRect().left;
  tip.style.left = Math.min(left + 12, chart.box.clientWidth - tip.offsetWidth - 8) + "px";
  chartDraw(index);
}
document.addEventListener("DOMContentLoaded", chartInit);

// A pool of the Pool page, saved whole through the API (its certificate can exceed a form post).
// a pool form's entry, as `PUT /api/system/pools/{id}` takes it
// shows the fields of the protocol chosen in a pool form and hides the others', which are still saved
function poolProtocol(select) {
  for (const part of select.form.querySelectorAll("[data-protocol]")) {
    part.classList.toggle("hidden", part.dataset.protocol !== select.value);
  }
}
function poolEntry(form) {
  const data = new FormData(form);
  const text = (name) => String(data.get(name) ?? "").trim();
  const number = (name) => Number(text(name) || 0);
  let url = text("stratumURL").replace(/^[a-z0-9+.-]+:\/\//i, "");
  let port = number("stratumPort");
  const match = url.match(/^(.*):(\d+)$/);
  if (match) { url = match[1]; port = Number(match[2]); }
  return {
    id: Number(form.dataset.pool),
    stratumProtocol: text("stratumProtocol") || "SV1",
    stratumURL: url,
    stratumPort: port,
    stratumUser: text("stratumUser"),
    stratumPassword: String(data.get("stratumPassword") ?? "x"),
    stratumSuggestedDifficulty: number("stratumSuggestedDifficulty"),
    stratumExtranonceSubscribe: data.get("stratumExtranonceSubscribe") === "true",
    stratumTLS: number("stratumTLS"),
    stratumCert: String(data.get("stratumCert") ?? ""),
    stratumV2ChannelType: text("stratumV2ChannelType") || "extended",
    stratumV2AuthorityPubkey: text("stratumV2AuthorityPubkey"),
    stratumV2RequireAuth: data.get("stratumV2RequireAuth") === "true",
    stratumDecodeCoinbase: data.get("stratumDecodeCoinbase") === "true",
    stratumShareWarning: data.get("stratumShareWarning") === "true",
    datumPoolPubkey: text("datumPoolPubkey"),
    datumNodeURL: text("datumNodeURL"),
    datumNodePort: number("datumNodePort"),
    datumNodeUser: String(data.get("datumNodeUser") ?? ""),
    datumNodePassword: String(data.get("datumNodePassword") ?? ""),
    datumCoinbaseTag: text("datumCoinbaseTag"),
    payoutAddress: text("payoutAddress"),
    graffiti: String(data.get("graffiti") ?? ""),
  };
}
// saves a pool form; its error, or null
async function putPool(form) {
  const entry = poolEntry(form);
  try {
    const r = await fetch("/api/system/pools/" + entry.id, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(entry),
    });
    if (r.ok) return null;
    const body = await r.json().catch(() => ({}));
    return "Pool " + (entry.id + 1) + ": " + (body.message || "Invalid pool settings");
  } catch (e) {
    return "Pool " + (entry.id + 1) + ": " + e.message;
  }
}
async function savePool(event) {
  event.preventDefault();
  const form = event.target;
  const error = await putPool(form);
  showToast(error ? "error" : "success", error || "Saved pool settings");
  // the form again from the saved pool, with its warning if it has one
  if (!error) htmx.ajax("GET", "/fragment/pool/" + form.dataset.pool, { target: form.parentElement, swap: "innerHTML" });
}
// every pool form opened on the page, then the active pool selection
async function savePools() {
  const errors = [];
  for (const form of document.querySelectorAll("form[data-pool]")) {
    // the empty slot left as it was
    if (!form.stratumURL || !form.stratumURL.value.trim()) continue;
    const error = await putPool(form);
    if (error) errors.push(error);
  }
  const selection = document.getElementById("pool-selection");
  if (selection && !errors.length) {
    try {
      const r = await fetch("/pool", { method: "POST", body: new URLSearchParams(new FormData(selection)) });
      if (!r.ok) errors.push("Active pool selection: HTTP " + r.status);
    } catch (e) {
      errors.push("Active pool selection: " + e.message);
    }
  }
  showToast(errors.length ? "error" : "success", errors.length ? errors.join("; ") : "Saved pool settings");
  if (!errors.length) setTimeout(() => location.reload(), 1000);
}

// The custom web interface, from the www partition: on or off at once.
// Updates locked until the BOOT button is pressed: the controls that update or activate a
// firmware (`data-ota`) follow the state the Update page polls.
function otaLockApply() {
  const state = document.getElementById("ota-state");
  if (!state) return;
  const locked = state.dataset.locked === "1";
  document.querySelectorAll("[data-ota]").forEach((el) => {
    if (el.tagName !== "LABEL") el.disabled = locked;
    el.classList.toggle("disabled", locked);
  });
}
document.addEventListener("DOMContentLoaded", otaLockApply);
document.addEventListener("htmx:afterSettle", otaLockApply);
// the button protection of updates, on or off; off needs them unlocked
async function setOtaButtonRequired(input) {
  const on = input.checked;
  try {
    const r = await fetch("/api/system", {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ otaButtonRequired: on ? 1 : 0 }),
    });
    if (!r.ok) {
      const answer = await r.json().catch(() => ({}));
      throw new Error(answer.message || "HTTP " + r.status);
    }
    showToast("success", on ? "Updates need a BOOT button press" : "Updates no longer need a BOOT button press");
  } catch (e) {
    input.checked = !on;
    showToast("error", e.message);
  }
  htmx.trigger("#ota-lock", "refresh");
}
async function setCustomWww(on) {
  try {
    const r = await fetch("/api/system", {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ useCustomWWW: on ? 1 : 0 }),
    });
    if (!r.ok) throw new Error((await r.text()) || "HTTP " + r.status);
    showToast("success", on ? "Custom web UI enabled" : "Custom web UI disabled");
    if (on) setTimeout(() => location.reload(), 1000);
  } catch (e) {
    showToast("error", "Saving failed: " + e.message);
  }
}

// Auto-tune: the start form, the running point and the heat map of the results, from
// `/api/system/autotune`; the points clicked are measured again
// (`POST /api/system/autotune/retest`), or a measured one applied, its frequency and core voltage
// saved through `PATCH /api/system`; the grid is made larger by
// `POST /api/system/autotune/extend`
const AUTOTUNE_REASONS = {
  errors: "Too many errors", temperature: "ASIC temp. limit", vrTemperature: "VR temp. limit",
  power: "Power limit", current: "Current limit", inputVoltage: "Input voltage low",
  regulatorFault: "Regulator fault", hashDomain: "Hash domain stopped", chip: "Chip stopped",
  chain: "Chain error", noHashrate: "No hashrate", notApplied: "Not reached",
  lowHashrate: "Low hashrate",
};
const AUTOTUNE_ENDS = {
  completed: "Test completed", stopped: "Test stopped", interrupted: "Test interrupted by a restart",
  overheat: "Test ended by the overheat protection", hardwareFault: "Test ended by a hardware fault",
  settingsChanged: "Test ended: the frequency or core voltage settings changed",
  paused: "Test ended: mining was paused",
};
const AUTOTUNE_PHASES = {
  applying: "applying", cooling: "cooling down", settling: "settling", measuring: "measuring",
  restoring: "restoring the settings",
};
const AUTOTUNE_BEST = 5;
let autotune = null;
// the cells chosen on the map
let autotunePicked = [];
// the test the extension's form was last filled from
let autotuneExtendOf = "";

function autotuneInit() {
  if (!document.getElementById("autotune")) return;
  document.getElementById("at-form").addEventListener("input", autotuneEstimate);
  document.getElementById("at-picked-measure").addEventListener("input", autotunePickedShow);
  document.getElementById("at-extend").addEventListener("input", autotuneExtendEstimate);
  autotuneEstimate();
  autotunePoll();
  setInterval(autotunePoll, 5000);
  window.addEventListener("resize", autotuneDraw);
}
document.addEventListener("DOMContentLoaded", autotuneInit);

async function autotunePoll() {
  try {
    const r = await fetch("/api/system/autotune", { cache: "no-store" });
    if (!r.ok) return;
    autotune = await r.json();
  } catch (_) {
    return;
  }
  autotuneRender();
}
function autotuneDuration(s) {
  s = Math.max(0, Math.round(s));
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = s % 60;
  if (h) return h + " h " + String(m).padStart(2, "0") + " min";
  if (m) return m + " min " + String(sec).padStart(2, "0") + " s";
  return sec + " s";
}
// the values of an axis as the device makes them: from the lowest by the step, the highest last
function autotuneAxis(min, max, step) {
  if (!(step > 0) || !(min <= max)) return [];
  const values = [];
  for (let v = min; v < max && values.length <= 100; v += step) values.push(v);
  values.push(max);
  return values;
}
function autotuneFormValues(form = "at-form") {
  const body = {};
  for (const input of document.querySelectorAll("#" + form + " input[name]")) {
    if (input.value !== "") body[input.name] = Number(input.value);
  }
  return body;
}
function autotuneEstimate() {
  const v = autotuneFormValues();
  const nv = autotuneAxis(v.voltageMin, v.voltageMax, v.voltageStep).length;
  const nf = autotuneAxis(v.frequencyMin, v.frequencyMax, v.frequencyStep).length;
  const max = (autotune && autotune.bounds && autotune.bounds.maxSteps) || 16;
  const el = document.getElementById("at-estimate");
  if (!nv || !nf) {
    el.textContent = "Each range needs its lowest value at most its highest, and a step.";
  } else if (nv > max || nf > max) {
    el.textContent = "At most " + max + " values per axis: choose a larger step.";
  } else {
    const per = (v.settle ?? 60) + (v.measure ?? 600) + 30;
    el.textContent = nv + " core voltages × " + nf + " frequencies: " + nv * nf + " points, at most " +
      autotuneDuration(nv * nf * per) + " (less when a core voltage stops early).";
  }
}
function autotuneCells(at) {
  const index = {};
  at.fields.forEach((name, i) => { index[name] = i; });
  return at.cells.map((row) => {
    const cell = {};
    for (const [name, i] of Object.entries(index)) cell[name] = row[i];
    return cell;
  });
}
function autotunePoint(at, v, f) {
  return at.voltages[v] + " mV, " + at.frequencies[f] + " MHz";
}
// the form shows the running test's ranges, limits and durations
function autotuneFill(at) {
  if (!at.voltages || !at.frequencies) return;
  const set = (name, value) => {
    const input = document.querySelector("#at-form input[name='" + name + "']");
    if (input && value !== null && value !== undefined) input.value = value;
  };
  for (const [axis, values] of [["voltage", at.voltages], ["frequency", at.frequencies]]) {
    set(axis + "Min", values[0]);
    set(axis + "Max", values[values.length - 1]);
    if (values.length > 1) set(axis + "Step", values[1] - values[0]);
  }
  set("maxTemp", at.limits.maxTemp);
  set("maxVrTemp", at.limits.maxVrTemp);
  set("maxPower", at.limits.maxPower);
  set("minHashrate", at.limits.minHashrate);
  set("settle", at.settle);
  set("measure", at.measure);
}
function autotuneRender() {
  const at = autotune;
  const running = !!at.running;
  if (running) {
    autotuneFill(at);
    autotunePicked = [];
  }
  for (const input of document.querySelectorAll("#at-form input")) input.disabled = running;
  document.getElementById("at-start").classList.toggle("hidden", running);
  document.getElementById("at-stop").classList.toggle("hidden", !running);
  autotuneEstimate();
  const status = document.getElementById("at-status");
  const cells = at.cells ? autotuneCells(at) : [];
  const tested = cells.filter((c) => ["done", "failed", "interrupted", "running"].includes(c.state)).length;
  const skipped = cells.filter((c) => c.state === "skipped").length;
  let html = "";
  if (at.state === "idle") {
    html = "<div class='muted'>No test yet.</div>";
  } else if (running && at.current && at.current.phase === "restoring") {
    html = "<div><b>" + escapeHtml(AUTOTUNE_ENDS[at.state] || at.state) + "</b>: restoring the settings, " +
      at.current.coreVoltage + " mV and " + at.current.frequency + " MHz…</div>";
  } else if (running && at.current) {
    const c = at.current;
    const left = c.duration ? autotuneDuration(c.duration - c.elapsed) + " left" : autotuneDuration(c.elapsed);
    html = "<div class='at-now'>Testing <b>" + c.coreVoltage + " mV, " + c.frequency + " MHz</b>: " +
      escapeHtml(AUTOTUNE_PHASES[c.phase] || c.phase) + ", " + left +
      (c.waiting ? " <span class='badge amber'>waiting for work from the pool</span>" : "") + "</div>" +
      "<div class='muted'>" + (at.retest
        ? "Testing again, point " + (at.retest.points - at.retest.left + 1) + " of " + at.retest.points
        : "Point " + tested + " of " + (cells.length - skipped)) +
      ", at most " + autotuneDuration(at.remaining) + " left in the test. The settings come back at the end" +
      (at.retest ? ", and the other points keep their results" : "") + ".</div>";
    if (c.duration) {
      const pct = Math.min(100, (100 * c.elapsed) / c.duration);
      html += "<div class='bar at-bar'><span style='width:" + pct.toFixed(1) + "%'></span></div>";
    }
  } else if (running) {
    html = "<div>Starting…</div>";
  } else {
    const failed = cells.filter((c) => c.state === "failed").length;
    html = "<div><b>" + escapeHtml(AUTOTUNE_ENDS[at.state] || at.state) + "</b>: " + tested + " of " +
      cells.length + " points tested, " + failed + " failed. The settings came back to " +
      at.settings.coreVoltage + " mV, " + at.settings.frequency + " MHz.</div>";
  }
  status.innerHTML = html;
  autotuneSummary(cells);
  autotuneDraw();
  autotunePickedShow();
  autotuneExtendShow();
}
// the form that extends the last test, filled with its values when they change
function autotuneExtendShow() {
  const at = autotune;
  const shown = !!at.cells && !at.running;
  document.getElementById("at-extend").classList.toggle("hidden", !shown);
  if (!shown) return;
  const of = JSON.stringify([at.voltages, at.frequencies, at.settle, at.measure]);
  if (of !== autotuneExtendOf) {
    autotuneExtendOf = of;
    const set = (name, value, min, max) => {
      const input = document.querySelector("#at-extend input[name='" + name + "']");
      input.value = value;
      if (min !== undefined) input.min = min;
      if (max !== undefined) input.max = max;
    };
    // an axis only gets longer
    for (const [axis, values] of [["voltage", at.voltages], ["frequency", at.frequencies]]) {
      const lowest = values[0], highest = values[values.length - 1];
      set(axis + "Min", lowest, at.bounds[axis + "Min"], lowest);
      set(axis + "Max", highest, highest, at.bounds[axis + "Max"]);
    }
    set("settle", at.settle);
    set("measure", at.measure);
  }
  autotuneExtendEstimate();
}
// the values of an axis as the device extends it: by its step, the largest between two values
function autotuneExtendAxis(values, min, max, step) {
  const steps = values.slice(1).map((v, i) => v - values[i]);
  if (steps.length) step = Math.max(...steps);
  const axis = [...values];
  while (axis[0] > min && axis.length <= 100) axis.unshift(Math.max(axis[0] - step, min));
  while (axis[axis.length - 1] < max && axis.length <= 100) axis.push(Math.min(axis[axis.length - 1] + step, max));
  return axis;
}
// the points an extension adds, and those the test left
function autotuneExtendEstimate() {
  const at = autotune;
  if (!at || !at.cells) return;
  const v = autotuneFormValues("at-extend");
  const voltages = autotuneExtendAxis(at.voltages, v.voltageMin, v.voltageMax, at.defaults.voltageStep);
  const frequencies = autotuneExtendAxis(at.frequencies, v.frequencyMin, v.frequencyMax, at.defaults.frequencyStep);
  const cells = autotuneCells(at), nf = at.frequencies.length;
  let points = 0, left = 0;
  for (const mv of voltages) {
    for (const mhz of frequencies) {
      const i = at.voltages.indexOf(mv), f = at.frequencies.indexOf(mhz);
      if (i >= 0 && f >= 0) {
        if (["pending", "interrupted"].includes(cells[i * nf + f].state)) left++;
      } else if (i >= 0) {
        if (mhz < at.frequencies[0] || !at.ended.voltages.includes(i)) points++;
      } else if (f >= 0) {
        if (mv < at.voltages[0] || !at.ended.frequencies.includes(f)) points++;
      } else {
        points++;
      }
    }
  }
  const el = document.getElementById("at-extend-estimate");
  const max = at.bounds.maxSteps;
  const tooMany = voltages.length > max || frequencies.length > max;
  if (tooMany) {
    el.textContent = "At most " + max + " values per axis: extend the test less far.";
  } else if (points + left === 0) {
    el.textContent = "Nothing to add yet: extend the core voltages or the frequencies.";
  } else {
    const per = (v.settle ?? at.settle) + (v.measure ?? at.measure) + 30;
    el.textContent = voltages.length + " core voltages × " + frequencies.length + " frequencies: " +
      [points && points + " points added", left && left + " left by the test"].filter(Boolean).join(", ") +
      ", at most " + autotuneDuration((points + left) * per) + " (less when a core voltage or a frequency stops early).";
  }
  document.getElementById("at-extend-start").disabled = tooMany || points + left === 0;
}
// chooses the cells `picked`
function autotunePick(picked) {
  const measure = document.getElementById("at-picked-measure");
  if (!autotunePicked.length && picked.length) measure.value = autotune.measure;
  autotunePicked = picked;
  autotuneDraw();
  autotunePickedShow();
}
function autotuneToggle(i) {
  if (!autotune || autotune.running) return;
  autotunePick(autotunePicked.includes(i) ? autotunePicked.filter((p) => p !== i) : [...autotunePicked, i]);
}
// the most efficient points measured, the best first
function autotuneBest(cells) {
  return cells.map((c, i) => [c, i]).filter(([c]) => c.state === "done" && c.efficiency !== null)
    .sort(([a], [b]) => a.efficiency - b.efficiency).slice(0, AUTOTUNE_BEST).map(([, i]) => i);
}
function autotunePickBest() {
  if (autotune && autotune.cells && !autotune.running) autotunePick(autotuneBest(autotuneCells(autotune)));
}
// the points chosen and what can be done with them
function autotunePickedShow() {
  const at = autotune;
  const n = autotunePicked.length;
  document.getElementById("at-picked").classList.toggle("hidden", !n);
  if (!n) return;
  const cells = autotuneCells(at), nf = at.frequencies.length;
  const name = (i) => autotunePoint(at, Math.floor(i / nf), i % nf);
  let text = n + " points: " + [...autotunePicked].sort((a, b) => a - b).map(name).join("; ");
  const one = n === 1 ? cells[autotunePicked[0]] : null;
  if (one) {
    text = name(autotunePicked[0]) + ": ";
    if (one.state === "done") {
      text += (one.efficiency !== null ? one.efficiency.toFixed(2) + " J/TH, " : "") + hashSuffix(one.hashrate) +
        ", measured " + autotuneDuration(one.seconds);
    } else if (one.state === "failed") {
      text += "failed (" + (AUTOTUNE_REASONS[one.reason] || one.reason) + ")";
    } else {
      text += "not tested";
    }
  }
  document.getElementById("at-picked-text").textContent = text;
  document.getElementById("at-apply").classList.toggle("hidden", !one || one.state !== "done");
  const measure = Number(document.getElementById("at-picked-measure").value);
  document.getElementById("at-picked-estimate").textContent =
    measure > 0 ? "at most " + autotuneDuration(n * (at.settle + measure + 30)) : "";
}
function autotuneSummary(cells) {
  const at = autotune;
  const box = document.getElementById("at-summary");
  if (!at.best) {
    box.innerHTML = cells.length ? "<div class='muted'>No point measured to the end yet." +
      (at.running ? "" : " Click points to test them again.") + "</div>" : "";
    return;
  }
  const [v, f] = at.best;
  const c = cells[v * at.frequencies.length + f];
  box.innerHTML = "<div>Best: <b>" + autotunePoint(at, v, f) + "</b>, " + c.efficiency.toFixed(2) + " J/TH (" +
    hashSuffix(c.hashrate) + ", " + c.power.toFixed(1) + " W" +
    (c.tempMax !== null ? ", " + c.tempMax.toFixed(1) + " °C max" : "") + ")</div>" +
    (at.running ? "" : "<button class='btn btn-small' type='button' onclick='autotuneApply(" + v + "," + f + ")'>Apply</button>" +
      "<button class='btn btn-small btn-secondary' type='button' onclick='autotunePickBest()'>Choose the " +
      autotuneBest(cells).length + " best</button>") +
    "<div class='muted'>" + (at.running ? "" : "Click points to test them again, for longer if needed, or to apply one. ") +
    "Settings in use: " + at.settings.coreVoltage + " mV, " + at.settings.frequency + " MHz.</div>";
}
function autotuneDraw() {
  const at = autotune;
  const svg = document.getElementById("at-map");
  const legend = document.getElementById("at-legend");
  if (!svg || !at) return;
  if (!at.cells) {
    svg.setAttribute("viewBox", "0 0 400 40");
    svg.setAttribute("width", "400");
    svg.setAttribute("height", "40");
    svg.innerHTML = "<text class='axis-text' x='0' y='24'>No results yet: start a test above.</text>";
    legend.innerHTML = "";
    return;
  }
  const cells = autotuneCells(at);
  const nv = at.voltages.length, nf = at.frequencies.length;
  const L = 78, R = 4, T = 4, B = 44;
  // cells of 82 to 150 px, the map scrolling sideways on a narrow screen
  const avail = Math.max(svg.parentElement.clientWidth, L + R + nf * 82);
  const cw = Math.min(150, (avail - L - R) / nf);
  const W = L + R + nf * cw;
  const ch = Math.max(80, Math.min(96, cw * 0.64));
  svg.classList.toggle("narrow", cw < 104);
  const H = T + nv * ch + B;
  svg.setAttribute("viewBox", "0 0 " + W + " " + H);
  svg.setAttribute("width", W);
  svg.setAttribute("height", H);
  const measured = cells.filter((c) => c.state === "done" && c.efficiency !== null).map((c) => c.efficiency);
  const lo = Math.min(...measured), hi = Math.max(...measured);
  // green for the best to red for 20 % above it or more, so that close points look close
  const span = Math.max(hi - lo, lo * 0.2);
  const color = (e) => {
    const t = Math.min(1, (e - lo) / span);
    return "hsl(" + (120 * (1 - t)).toFixed(0) + ",60%,36%)";
  };
  let out = "";
  for (let v = 0; v < nv; v++) {
    // the highest core voltage on top
    const y = T + (nv - 1 - v) * ch;
    out += "<text class='axis-text at-axis' x='" + (L - 10) + "' y='" + (y + ch / 2 + 4) + "' text-anchor='end'>" +
      at.voltages[v] + " mV</text>";
    for (let f = 0; f < nf; f++) {
      out += autotuneCell(cells[v * nf + f], v, f, L + f * cw, y, cw, ch, color);
    }
  }
  for (let f = 0; f < nf; f++) {
    out += "<text class='axis-text at-axis' x='" + (L + f * cw + cw / 2) + "' y='" + (T + nv * ch + 18) +
      "' text-anchor='middle'>" + at.frequencies[f] + "</text>";
  }
  out += "<text class='axis-text' x='" + (L + (W - L - R) / 2) + "' y='" + (H - 6) +
    "' text-anchor='middle'>Frequency (MHz)</text>";
  svg.innerHTML = out;
  let items = "";
  if (measured.length) {
    items += "<span class='at-scale'><span>J/TH, lower is better: " + lo.toFixed(2) + "</span><i style='background:linear-gradient(to right," +
      color(lo) + "," + color((lo + hi) / 2) + "," + color(hi) + ")'></i><span>" + hi.toFixed(2) + "</span></span>";
  }
  items += "<span><i class='at-swatch failed'></i>failed</span><span><i class='at-swatch empty'></i>not tested</span>" +
    "<span>★ best</span><span><i class='at-swatch inuse'></i>settings in use</span>";
  legend.innerHTML = items;
}
function autotuneCell(c, v, f, x, y, w, h, color) {
  const at = autotune;
  const lines = [];
  let fill = "", cls = "at-cell " + c.state;
  const clickable = !at.running;
  const i = v * at.frequencies.length + f;
  if (c.state === "done") {
    if (c.efficiency !== null) {
      fill = color(c.efficiency);
      lines.push([c.efficiency.toFixed(2) + " J/TH", "at-big"]);
    }
    lines.push([hashSuffix(c.hashrate), ""]);
    if (c.tempMax !== null) lines.push([c.tempMax.toFixed(1) + " °C", ""]);
    if (c.fanMax !== null) lines.push(["fan " + c.fanMax + " %", ""]);
  } else if (c.state === "failed") {
    lines.push([AUTOTUNE_REASONS[c.reason] || "Failed", "at-big"]);
    if (c.power !== null) lines.push([c.power.toFixed(1) + " W max", ""]);
    if (c.tempMax !== null) lines.push([c.tempMax.toFixed(1) + " °C max", ""]);
    if (c.fanMax !== null) lines.push(["fan " + c.fanMax + " % max", ""]);
  } else if (c.state === "running") {
    // as measured so far
    const p = at.current;
    lines.push([c.efficiency !== null ? c.efficiency.toFixed(2) + " J/TH" : "testing", "at-big"]);
    if (c.hashrate !== null) lines.push([hashSuffix(c.hashrate), ""]);
    if (c.power !== null) lines.push([c.power.toFixed(1) + " W", ""]);
    if (p && p.duration) lines.push([(AUTOTUNE_PHASES[p.phase] || p.phase) + " " + autotuneDuration(p.duration - p.elapsed), ""]);
    else if (p) lines.push([AUTOTUNE_PHASES[p.phase] || p.phase, ""]);
  } else if (c.state === "interrupted") {
    lines.push(["interrupted", ""]);
  } else {
    lines.push([c.state === "pending" && at.running ? "pending" : "not tested", ""]);
  }
  if (c.errors > 0) lines.push(["⚠ " + c.errors + (c.errors > 1 ? " errors" : " error"), "at-err"]);
  const inUse = at.settings.coreVoltage === at.voltages[v] && Math.round(at.settings.frequency) === at.frequencies[f];
  const best = at.best && at.best[0] === v && at.best[1] === f;
  const title = [autotunePoint(at, v, f)];
  if (c.state === "done" || c.state === "failed" || c.state === "running") {
    if (c.state === "failed") title.push("Failed: " + (AUTOTUNE_REASONS[c.reason] || c.reason));
    if (c.state === "running") title.push("Testing, as measured so far");
    if (c.hashrate !== null) title.push("Hashrate: " + hashSuffix(c.hashrate));
    if (c.power !== null) title.push((c.state === "failed" ? "Power (highest): " : "Power: ") + c.power.toFixed(2) + " W");
    if (c.efficiency !== null) title.push("Efficiency: " + c.efficiency.toFixed(2) + " J/TH");
    if (c.tempAvg !== null) title.push("ASIC: " + c.tempAvg.toFixed(1) + " °C, " + c.tempMax.toFixed(1) + " °C max");
    if (c.vrTempAvg !== null) title.push("VR: " + c.vrTempAvg.toFixed(1) + " °C, " + c.vrTempMax.toFixed(1) + " °C max");
    if (c.fanMax !== null) title.push("Fan: " + c.fanMax + " % max");
    if (c.coreVoltage !== null) title.push("Core voltage read: " + c.coreVoltage + " mV");
    title.push("Nonces: " + c.nonces + ", in error: " + c.errors);
    title.push("Measured: " + autotuneDuration(c.seconds));
  }
  if (clickable) title.push("Click to choose");
  let out = "<g class='" + cls + (clickable ? " clickable" : "") + (inUse ? " inuse" : "") +
    (autotunePicked.includes(i) ? " picked" : "") + "'" +
    (clickable ? " onclick='autotuneToggle(" + i + ")'" : "") + "><title>" + escapeHtml(title.join("\n")) + "</title>" +
    "<rect x='" + (x + 2) + "' y='" + (y + 2) + "' width='" + (w - 4) + "' height='" + (h - 4) + "' rx='3'" +
    (fill ? " style='fill:" + fill + "'" : "") + "/>";
  const cx = x + w / 2, top = y + h / 2 - (lines.length - 1) * 8 + 4;
  lines.forEach(([text, kind], i) => {
    out += "<text x='" + cx + "' y='" + (top + i * 16) + "' text-anchor='middle'" + (kind ? " class='" + kind + "'" : "") + ">" +
      escapeHtml(text) + "</text>";
  });
  if (best) out += "<text x='" + (x + w - 7) + "' y='" + (y + 15) + "' text-anchor='end' class='at-star'>★</text>";
  return out + "</g>";
}
function autotuneStart(event) {
  event.preventDefault();
  return autotunePost("start", autotuneFormValues());
}
function autotuneRetest(event) {
  event.preventDefault();
  const at = autotune, nf = at.frequencies.length;
  return autotunePost("retest", {
    points: autotunePicked.map((i) => [at.voltages[Math.floor(i / nf)], at.frequencies[i % nf]]),
    measure: Number(document.getElementById("at-picked-measure").value),
  });
}
function autotuneExtend(event) {
  event.preventDefault();
  return autotunePost("extend", autotuneFormValues("at-extend"));
}
async function autotunePost(action, body) {
  try {
    const r = await fetch("/api/system/autotune/" + action, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    const answer = await r.json().catch(() => ({}));
    showToast(r.ok ? "success" : "error", answer.message || "HTTP " + r.status);
  } catch (e) {
    showToast("error", "Starting the test failed: " + e.message);
  }
  setTimeout(autotunePoll, 500);
}
async function autotuneStop() {
  if (!confirm("Stop the auto-tune test? The settings come back, and the points measured so far are kept.")) return;
  try {
    const r = await fetch("/api/system/autotune/stop", { method: "POST" });
    const answer = await r.json().catch(() => ({}));
    showToast(r.ok ? "success" : "error", answer.message || "HTTP " + r.status);
  } catch (e) {
    showToast("error", "Stopping the test failed: " + e.message);
  }
  setTimeout(autotunePoll, 500);
}
function autotuneApplyPicked() {
  const i = autotunePicked[0], nf = autotune.frequencies.length;
  return autotuneApply(Math.floor(i / nf), i % nf);
}
async function autotuneApply(v, f) {
  const at = autotune;
  if (!at || at.running) return;
  const voltage = at.voltages[v], frequency = at.frequencies[f];
  if (!confirm("Apply " + voltage + " mV and " + frequency + " MHz? They are saved as the frequency and core voltage settings.")) return;
  try {
    const r = await fetch("/api/system", {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ coreVoltage: voltage, frequency: frequency }),
    });
    if (!r.ok) throw new Error((await r.text()) || "HTTP " + r.status);
    showToast("success", "Applied " + voltage + " mV and " + frequency + " MHz");
  } catch (e) {
    showToast("error", "Applying failed: " + e.message);
  }
  setTimeout(autotunePoll, 500);
}

// Core diagnosis: the start form, where it stands, and each chip's cores in a grid (a row per
// hash domain), coloured by verdict, hits, error rate or hash clock, from `/api/system/cores`
const CORES_VERDICTS = {
  ok: "OK", errors: "Errors", slow: "Slow", dead: "Dead", clock: "Clock off", noAnswer: "No answer",
};
const CORES_ENDS = {
  completed: "Diagnosis completed", stopped: "Diagnosis stopped",
  frequencyChanged: "Diagnosis ended early: the frequency changed", interrupted: "Diagnosis interrupted",
};
const CORES_PHASES = {
  waiting: "waiting for a frequency change to end", starting: "reading the cores",
  counting: "counting the nonces of every core", reading: "reading the cores",
};
let cores = null;
let coresColour = "verdict";
// what the result drawn shows: redrawn only when it changes, so that a table opened stays open
let coresDrawn = "";
let coresTimer = null;

function coresInit() {
  if (!document.getElementById("cd-form")) return;
  coresPoll();
  window.addEventListener("resize", coresDraw);
}
document.addEventListener("DOMContentLoaded", coresInit);

async function coresPoll() {
  clearTimeout(coresTimer);
  try {
    const r = await fetch("/api/system/cores", { cache: "no-store" });
    if (r.ok) {
      cores = await r.json();
      coresRender();
    }
  } catch (_) {}
  coresTimer = setTimeout(coresPoll, cores && cores.running ? 2000 : 10000);
}
function coresRender() {
  const cd = cores;
  const running = !!cd.running;
  document.getElementById("cd-duration").disabled = running;
  document.getElementById("cd-start").classList.toggle("hidden", running);
  document.getElementById("cd-stop").classList.toggle("hidden", !running);
  const status = document.getElementById("cd-status");
  let html = "";
  if (running && cd.progress) {
    const p = cd.progress;
    html = "<div class='at-now'>" + escapeHtml(CORES_PHASES[p.phase] || p.phase) +
      (p.phase === "counting" ? ": " + autotuneDuration(Math.max(0, p.duration - p.elapsed)) + " left, " +
        p.nonces.toLocaleString() + " nonces" : "…") + "</div>";
    if (p.phase === "counting" && p.duration) {
      const pct = Math.min(100, (100 * p.elapsed) / p.duration);
      html += "<div class='bar at-bar'><span style='width:" + pct.toFixed(1) + "%'></span></div>";
    }
  } else if (cd.state === "idle") {
    html = "<div class='muted'>No diagnosis yet.</div>";
  } else {
    html = "<div><b>" + escapeHtml(CORES_ENDS[cd.state] || cd.state) + "</b>" +
      (cd.reason ? ": " + escapeHtml(cd.reason) : "") + "</div>";
  }
  status.innerHTML = html;
  coresTune();
  const t = cd.tuning;
  const shown = cd.state + "|" + running + "|" + (cd.result ? cd.result.duration + "/" + cd.result.nonces : "") +
    "|" + (t ? t.state + "/" + t.applied : "");
  if (shown !== coresDrawn) {
    coresDrawn = shown;
    coresDraw();
  }
}
function coresDraw() {
  const cd = cores;
  const box = document.getElementById("cd-result");
  if (!box || !cd) return;
  const r = cd.result;
  if (!r || cd.running) {
    box.innerHTML = "";
    return;
  }
  const at = (core, field) => core[r.fields.indexOf(field)];
  // a diagnosis interrupted or stopped before it started leaves the last one made
  const title = cd.state === r.end ? "Result" : "Last result";
  let out = "<div class='card'><div class='card-title'>" + title + "</div><div class='cd-summary'>" +
    (r.at ? new Date(r.at * 1000).toLocaleString() + ": " : "") +
    r.duration.toFixed(1) + " s at " + r.frequency + " MHz, " + r.nonces.toLocaleString() + " nonces counted" +
    (r.slowedCores ? ", " + r.slowedCores + " core(s) slowed." : ".") +
    " <a href='/api/system/cores' download='core-diagnosis.json'>Download the data</a></div>";
  const counted = r.coreCounts !== false;
  if (r.unattributed > 0 || r.droppedBytes > 0) {
    out += "<div class='message warn'>" + r.unattributed + " nonce(s) of no known core and " + r.droppedBytes +
      " byte(s) lost on the serial line: some cores' " + (counted ? "errors may read higher" : "hits may read lower") +
      ".</div>";
  }
  if (!counted) {
    out += "<div class='muted cd-note'>A core's hits are the good nonces it returned: this ASIC has no hit count " +
      "to read, so the errors of each core are not known.</div>";
  }
  const clocks = r.chips.some((chip) => chip.medianClock !== null);
  const colours = [["verdict", "Verdict"], ["hits", "Hits"], ...(counted ? [["errors", "Error rate"]] : []),
    ...(clocks ? [["clock", "Hash clock"]] : [])];
  if (!colours.some(([k]) => k === coresColour)) coresColour = "verdict";
  if (r.rxErrors > 0) {
    out += "<div class='muted cd-note'>" + r.rxErrors + " receive error(s) on the serial line: the cores whose answer was lost were read again one by one.</div>";
  }
  out += "<div class='field cd-colour'><label>Colour by</label><select onchange='coresColour=this.value;coresDraw()'>";
  for (const [k, label] of colours) {
    out += "<option value='" + k + "'" + (k === coresColour ? " selected" : "") + ">" + label + "</option>";
  }
  out += "</select></div>";
  const flagged = [];
  r.chips.forEach((chip, i) => {
    out += coresChip(r, chip, i, at);
    chip.core.forEach((core, c) => { if (at(core, "verdict") !== "ok") flagged.push([i, c, core, chip]); });
  });
  out += coresLegend(counted, clocks) + "</div>";
  const head = "<tr><th>ASIC</th><th>Core</th><th>Domain</th><th>Verdict</th><th>Hits</th><th>Nonces</th>" +
    "<th>Errors</th><th>Error rate</th><th>Hash clock</th></tr>";
  const row = (i, c, core, chip) => {
    const hits = at(core, "hits"), errors = at(core, "errors"), clock = at(core, "clock");
    return "<tr class='cd-" + at(core, "verdict") + "'><td>" + i + "</td><td>" + c + "</td><td>" +
      Math.floor((c * chip.domains) / chip.cores) + "</td><td>" +
      escapeHtml(CORES_VERDICTS[at(core, "verdict")] || at(core, "verdict")) + "</td><td>" + (hits ?? "–") +
      "</td><td>" + at(core, "nonces") + (at(core, "invalid") ? " (" + at(core, "invalid") + " invalid)" : "") +
      "</td><td>" + (errors ?? "–") + "</td><td>" + (hits && errors !== null ? ((100 * errors) / hits).toFixed(1) + " %" : "–") +
      "</td><td>" + (clock !== null ? clock.toFixed(1) + " MHz" : "–") + "</td></tr>";
  };
  out += "<div class='card'><div class='card-title'>Cores to look at</div>";
  if (flagged.length) {
    out += "<div class='cd-table-wrap'><table class='cd-table'>" + head +
      flagged.map(([i, c, core, chip]) => row(i, c, core, chip)).join("") + "</table></div>";
  } else {
    out += "<div class='muted'>Every core answered and none stands out.</div>";
  }
  out += "<details class='cd-all'><summary>All cores</summary><div class='cd-table-wrap'><table class='cd-table'>" + head;
  r.chips.forEach((chip, i) => chip.core.forEach((core, c) => { out += row(i, c, core, chip); }));
  out += "</table></div></details></div>";
  box.innerHTML = out;
}
function coresChip(r, chip, i, at) {
  const v = chip.verdicts;
  const names = (kind) => chip.core.map((core, c) => [c, at(core, "verdict")]).filter(([, k]) => k === kind).map(([c]) => c);
  const parts = [v.ok + " OK"];
  for (const kind of ["errors", "slow", "dead", "clock", "noAnswer"]) {
    if (v[kind]) {
      const list = names(kind);
      parts.push(v[kind] + " " + CORES_VERDICTS[kind].toLowerCase() + " (core" + (list.length > 1 ? "s " : " ") +
        list.slice(0, 12).join(", ") + (list.length > 12 ? "…" : "") + ")");
    }
  }
  const sum = (field) => chip.core.reduce((s, core) => s + (at(core, field) || 0), 0);
  const hits = sum("hits"), errors = sum("errors");
  const counted = r.coreCounts !== false;
  let out = "<div class='cd-chip'><div><b>ASIC " + i + "</b>: " + chip.cores + " cores, " + parts.join(", ") + "</div>" +
    "<div class='muted'>Median " + (chip.medianHits ?? "–") + " hits a core" +
    (chip.medianClock !== null ? ", hash clock " + chip.medianClock.toFixed(1) + " MHz" : "") +
    "; the cores' hits " + hits.toLocaleString() +
    (counted ? ", errors " + errors.toLocaleString() + (hits ? " (" + ((100 * errors) / hits).toFixed(2) + " %)" : "") : "") +
    (chip.counters.hits !== null ? "; the chip's own counters: " + chip.counters.hits.toLocaleString() + " hits, " +
      (chip.counters.errors ?? "–").toLocaleString() + " errors" : "") +
    (chip.tiers ? "; supply tiers " + chip.tiers.map((t) => (t === null ? "–" : t.toFixed(1))).join(", ") + " mV" +
      (chip.tiers.every((t) => t !== null) ? " (" + chip.tiers.reduce((a, t) => a + t, 0).toFixed(0) + " together)" : "") : "") +
    "</div>";
  // a row per hash domain, its cores in order, a domain of many cores on rows of at most 48,
  // narrower then
  const per = Math.ceil(chip.cores / chip.domains);
  const rowLen = Math.ceil(per / Math.ceil(per / 48)), rows = Math.ceil(per / rowLen);
  const L = chip.tiers ? 200 : chip.domains === 1 && rows > 1 ? 100 : 150, cw = rows > 1 ? 20 : 22, ch = 26, gap = 2;
  const W = L + rowLen * cw, H = chip.domains * rows * (ch + gap);
  const colour = coresColourOf(chip, at, coresShare(r));
  const slowed = coresSlowed();
  let svg = "<div class='at-map-wrap'><svg class='cd-grid' viewBox='0 0 " + W + " " + H + "' width='" + W + "' height='" + H + "'>";
  for (let d = 0; d < chip.domains; d++) {
    const y0 = d * rows * (ch + gap);
    const ofDomain = chip.core.filter((_, c) => Math.floor((c * chip.domains) / chip.cores) === d);
    const dh = ofDomain.reduce((s, core) => s + (at(core, "hits") || 0), 0);
    const de = ofDomain.reduce((s, core) => s + (at(core, "errors") || 0), 0);
    // the domain's supply tier, where the chip reads one per domain
    const tier = chip.tiers && chip.tiers.length === chip.domains ? chip.tiers[d] : null;
    for (let k = 0; k < rows; k++) {
      // a chip of one domain on several rows: each row its cores
      const label = chip.domains === 1 && rows > 1
        ? "Cores " + k * rowLen + "–" + (Math.min(per, (k + 1) * rowLen) - 1)
        : k > 0 ? "" : "D" + d + (r.coreCounts !== false ? " · " + (dh ? ((100 * de) / dh).toFixed(1) : "0") + " % err" : "") +
          (tier !== null ? " · " + tier.toFixed(1) + " mV" : "");
      svg += "<text class='axis-text' x='0' y='" + (y0 + k * (ch + gap) + ch / 2 + 4) + "'>" + label + "</text>";
    }
    chip.core.forEach((core, c) => {
      if (Math.floor((c * chip.domains) / chip.cores) !== d) return;
      const k = c - Math.ceil((d * chip.cores) / chip.domains);
      const x = L + (k % rowLen) * cw, y = y0 + Math.floor(k / rowLen) * (ch + gap);
      const verdict = at(core, "verdict"), hits = at(core, "hits"), errors = at(core, "errors"), clock = at(core, "clock");
      const role = slowed.get(i + ":" + c);
      const title = ["ASIC " + i + ", core " + c + " (domain " + d + ")", CORES_VERDICTS[verdict] || verdict,
        ...(role ? ["Slowed to " + cores.tuning.plan.clock.toFixed(1) + " MHz: " + CORES_ROLES[role]] : []),
        "Hits: " + (hits ?? "no answer"), "Nonces: " + at(core, "nonces") + (at(core, "invalid") ? ", " + at(core, "invalid") + " invalid" : ""),
        ...(counted ? ["Errors: " + (errors ?? "–") + (hits && errors !== null ? " (" + ((100 * errors) / hits).toFixed(1) + " %)" : ""),
          "Hash clock: " + (clock !== null ? clock.toFixed(1) + " MHz" : "–")] : []),
        ...(coresSmall(r, c) !== null ? ["Small cores: " + coresSmall(r, c) + " of " + r.smallCores + " (its hits judged by that share)"] : []),
        ...(r.restored || !counted ? [] : ["Count: " + (at(core, "start") ?? "–") + " → " + (at(core, "end") ?? "–")])];
      svg += "<g class='cd-cell cd-" + verdict + "'><title>" + escapeHtml(title.join("\n")) + "</title><rect x='" + (x + 1) +
        "' y='" + (y + 1) + "' width='" + (cw - 2) + "' height='" + (ch - 2) + "' rx='2' style='fill:" + colour(core, c) + "'/>" +
        "<text x='" + (x + cw / 2) + "' y='" + (y + ch / 2 + 3) + "' text-anchor='middle'>" + c + "</text>" +
        (role ? "<circle class='cd-slowed cd-slowed-" + role + "' cx='" + (x + cw - 5) + "' cy='" + (y + 5) + "' r='2.5'/>" : "") +
        "</g>";
    });
  }
  return out + svg + "</svg></div></div>";
}
// the small cores of core c when it has fewer than the others, else null
function coresSmall(r, c) {
  const short = (r.shortCores || []).find(([k]) => k === c);
  return short ? short[1] : null;
}
// the share of a full core's hits core c is expected to find
function coresShare(r) {
  return (c) => (coresSmall(r, c) !== null && r.smallCores ? coresSmall(r, c) / r.smallCores : 1);
}
function coresColourOf(chip, at, share) {
  const hue = (t) => "hsl(" + (120 * Math.max(0, Math.min(1, t))).toFixed(0) + ",55%,34%)";
  const grey = "var(--color-bg-hover)";
  if (coresColour === "hits") {
    return (core, c) => at(core, "hits") === null || !chip.medianHits ? grey :
      hue((at(core, "hits") / (chip.medianHits * share(c)) - 0.5) * 2);
  }
  if (coresColour === "errors") {
    return (core) => !at(core, "hits") ? grey : hue(1 - at(core, "errors") / at(core, "hits") / 0.2);
  }
  if (coresColour === "clock") {
    return (core) => at(core, "clock") === null || !chip.medianClock ? grey :
      hue(1 - Math.abs(at(core, "clock") / chip.medianClock - 1) / 0.05);
  }
  const verdicts = { ok: "hsl(120,55%,30%)", errors: "hsl(0,65%,42%)", slow: "hsl(38,85%,40%)", dead: "#1f1f1f",
    clock: "hsl(275,50%,45%)", noAnswer: grey };
  return (core) => verdicts[at(core, "verdict")] || grey;
}
const CORES_ROLES = { weak: "in error", balance: "balancing its hash domain" };
const CORES_TUNE_STATES = {
  trial: "Being tried", kept: "Kept", undone: "Undone by its trial", dropped: "Dropped",
};
// the cores the plan slows while it holds, by "chip:core"
function coresSlowed() {
  const t = cores && cores.tuning;
  const map = new Map();
  if (t && t.plan && (t.state === "trial" || t.state === "kept")) {
    t.plan.chips.forEach((list, i) => list.forEach(([c, role]) => map.set(i + ":" + c, role)));
  }
  return map;
}
// the cores of a plan, chip by chip
function coresPlanText(p) {
  return p.chips.map((list, i) => {
    if (!list.length) return "";
    const of = (role) => list.filter(([, k]) => k === role).map(([c]) => c).join(", ");
    return "<div>ASIC " + i + ": in error " + of("weak") + (of("balance") ? "; to balance them " + of("balance") : "") + "</div>";
  }).join("");
}
// a diagnosis's error rate and nonces a second
function coresFigures(f) {
  return (f.hits ? ((100 * f.errors) / f.hits).toFixed(2) : "–") + " % errors, " +
    (f.duration ? (f.nonces / f.duration).toFixed(1) : "–") + " nonces/s";
}
// the slowed cores: the plan and where it stands, or what the last diagnosis would slow
function coresTune() {
  const box = document.getElementById("cd-tune");
  const t = cores.tuning;
  if (!box) return;
  box.classList.toggle("hidden", !t || !t.supported);
  if (!t || !t.supported) return;
  const running = !!cores.running;
  let html = "";
  if (t.plan && t.state !== "none") {
    const p = t.plan;
    html += "<div><b>" + escapeHtml(CORES_TUNE_STATES[t.state] || t.state) + "</b>" +
      (t.reason ? ": " + escapeHtml(t.reason) : "") + "</div>" +
      "<div class='muted'>" + p.weak + " core(s) in error and " + p.balance + " to balance them at " +
      p.clock.toFixed(1) + " MHz, the chips at " + p.frequency.toFixed(1) + " MHz" +
      (t.state === "trial" || t.state === "kept"
        ? (t.applied ? ", on the chips now." : ", not on the chips now: they run at another frequency.")
        : ".") + "</div>" + coresPlanText(p) +
      "<div class='muted'>Before: " + coresFigures(p.baseline) +
      (t.trial ? "; with them slowed: " + coresFigures(t.trial) : "") + ".</div>";
    if (t.state === "trial" || t.state === "kept") {
      html += "<div class='buttons'><button class='btn btn-danger' type='button' onclick='coresTuneRemove()'>" +
        "Back to the chips' clock</button></div>";
    }
  }
  if (t.proposal) {
    const p = t.proposal;
    html += "<div class='cd-proposal'><div>The last diagnosis would slow " + p.weak + " core(s) in error and " +
      p.balance + " to balance them, to " + p.clock.toFixed(1) + " MHz, then try it for " +
      autotuneDuration(p.trialDuration) + ".</div>" + coresPlanText(p) +
      "<div class='buttons'><button class='btn' type='button' onclick='coresTuneStart()'" + (running ? " disabled" : "") +
      ">Slow the weak cores</button></div></div>";
  } else if (t.refusal && !(t.plan && (t.state === "trial" || t.state === "kept"))) {
    html += "<div class='muted'>" + escapeHtml(t.refusal) + ".</div>";
  }
  box.querySelector(".cd-tune-body").innerHTML = html;
}
async function coresPost(url, failed) {
  try {
    const r = await fetch(url, { method: "POST" });
    const answer = await r.json().catch(() => ({}));
    showToast(r.ok ? "success" : "error", answer.message || "HTTP " + r.status);
  } catch (e) {
    showToast("error", failed + ": " + e.message);
  }
  setTimeout(coresPoll, 500);
}
function coresTuneStart() {
  coresPost("/api/system/cores/tune", "Slowing the weak cores failed");
}
function coresTuneRemove() {
  coresPost("/api/system/cores/untune", "Taking the cores back failed");
}
// the colours' legend, without the verdicts a diagnosis without core counts or clocks cannot give
function coresLegend(counted, clocks) {
  if (coresColour !== "verdict") {
    const scale = { hits: ["half the median or fewer", "the median or more"], errors: ["20 % or more", "none"],
      clock: ["5 % off or more", "the median"] }[coresColour];
    return "<div class='at-legend'><span class='at-scale'><span>" + scale[0] + "</span><i></i><span>" + scale[1] +
      "</span></span><span><i class='at-swatch'></i>no reading</span></div>";
  }
  return "<div class='at-legend'>" + Object.entries(CORES_VERDICTS)
    .filter(([k]) => (counted || k !== "errors") && (clocks || k !== "clock")).map(([k, label]) =>
    "<span><i class='at-swatch cd-swatch cd-" + k + "'></i>" + label + "</span>").join("") + "</div>";
}
async function coresStart(event) {
  event.preventDefault();
  const duration = Number(document.getElementById("cd-duration").value);
  try {
    const r = await fetch("/api/system/cores/start", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ duration }),
    });
    const answer = await r.json().catch(() => ({}));
    showToast(r.ok ? "success" : "error", answer.message || "HTTP " + r.status);
  } catch (e) {
    showToast("error", "Starting the diagnosis failed: " + e.message);
  }
  setTimeout(coresPoll, 500);
}
async function coresStop() {
  try {
    const r = await fetch("/api/system/cores/stop", { method: "POST" });
    const answer = await r.json().catch(() => ({}));
    showToast(r.ok ? "success" : "error", answer.message || "HTTP " + r.status);
  } catch (e) {
    showToast("error", "Stopping the diagnosis failed: " + e.message);
  }
  setTimeout(coresPoll, 500);
}
