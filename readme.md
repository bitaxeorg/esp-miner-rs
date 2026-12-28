# ESP-Miner-rs

## Introduction

ESP-Miner-rs is a `#[no_std]` Rust Bitcoin miner firmware for the ESP32-S3 of the Bitaxe boards,
built on [esp-hal] and [embassy].

| Board | Board numbers, or revision | Name feature | ASIC | Core regulator | Fan and ASIC temperature |
|---|---|---|---|---|---|
| [BitaxeMax] | `102` (v2.2) | `bitaxe-max` | 1 × BM1397 | TPS40305 + DS4432 DAC, INA260 | EMC2101 |
| [BitaxeUltra] | `201`, `202`, `204`, `205` | | 1 × BM1366 | TPS40305 + DS4432 DAC, INA260 | EMC2101 (internal sensor) |
| [BitaxeUltra] | `207` | `bitaxe-ultra` | 1 × BM1366 | TPS546 | EMC2101 |
| [BitaxeHex] | `302`, `303` | `bitaxe-hex` (303) | 6 × BM1366 in 3 domains | TPS546, 12 V | EMC2302 (2 fans), 2 × TMP1075 |
| [BitaxeSupra] | `400`, `401` | | 1 × BM1368 | TPS40305 + DS4432 DAC, INA260 | EMC2101 (internal sensor) |
| [BitaxeSupra] | `402`, `403` | `bitaxe-supra` (403) | 1 × BM1368 | TPS546 | EMC2101 |
| [BitaxeGamma] | `600` to `603` | `bitaxe-gamma` (603) | 1 × BM1370 | TPS546 | EMC2101 |
| BitaxeGammaDuo | `650` | `bitaxe-gamma-duo` | 2 × BM1370 | TPS546 | EMC2101 |
| BitaxeSupraHex | `701`, `702` | `bitaxe-supra-hex` (702) | 6 × BM1368 in 3 domains | TPS546, 12 V | EMC2302 (2 fans), 2 × TMP1075 |
| [BitaxeGammaTurbo] | `801` | `bitaxe-gamma-turbo` | 2 × BM1370 | 2-phase TPS546, 12 V | EMC2103 |
| [BitaxeNajaDuo] | `1201` | `bitaxe-naja-duo` | 2 × BM1373 in series | 2-phase TPS546, 12 V | EMC2103 |
| [BitaxeGammaHex] | `1300` | `bitaxe-gamma-hex` | 6 × BM1370 in 2 domains | 4-phase TPS546, 12 V | EMC2103 |
| [NerdAxe] | rev 1.0.2 | `nerdaxe` | 1 × BM1366 | TPS40305 + DS4432 DAC, INA260 | EMC2101 (internal sensor) |
| [NerdAxe Gamma][NerdAxeGamma] | rev 2.3 | `nerdaxe-gamma` | 1 × BM1370 | TPS546 | EMC2101 |
| [NerdAxe Gaia][NerdAxeGaia] | rev 1.2 | `nerdaxe-gaia` | 1 × BM1373 | TPS546, 12 V | EMC2101 |
| [NerdQAxe+][NerdQAxe] | rev 5.0 | `nerdqaxe-plus` | 4 × BM1368 | 2-phase TPS53647, 12 V | EMC2302 (2 fans), TMP1075 |
| [NerdQAxe++][NerdQAxe] | rev 5.1.2, up to rev 6 | `nerdqaxe-plus-plus` | 4 × BM1370 | 3-phase TPS53647, 12 V | EMC2302 (2 fans), TMP1075 |

The NerdAxe boards, BitMaker's, and the NerdQAxe boards, shufps's, carry a LilyGO T-Display-S3 and its
colour display. They have no number, only their name and the revision printed on the board. The
revision 7 of the NerdQAxe++, with a TPS546 and its chips in two domains, is not supported: the
firmware leaves its chips unpowered and says so. None of them has run on hardware yet.

### Status

This is a proof of concept:
- The firmware mines on the boards it has run on so far: a Supra 401, a Gamma 600 and an Ultra
  204, since 2026-11-30, at the hashrate their chips should give, on Stratum V2, and they update
  through the web interface. The other boards are built from their schematics and have not run
  on hardware yet: treat them as untested.
- The BitaxeMax can't mine yet: the BM1397 needs midstates, which [bm13xx-rs] doesn't compute yet.
- The web interface follows AxeOS: dashboard, scoreboard, swarm, logs, system, pool, network,
  theme, settings and update pages, rendered on the device with [htmx], and the AxeOS JSON API
  (`/api/system/info`, `PATCH /api/system`, pools, statistics, scoreboard, OTA update…), so the
  tools that monitor AxeOS miners work with it. Only clients on a private network may use it.
- The pools speak Stratum V1, or Stratum V2 (the `stratumProtocol` of AxeOS) on a standard or an
  extended channel, through the `no_std` crates of the [Stratum Reference Implementation][SRI]:
  the Noise handshake checks the pool's certificate against its authority public key, with the
  time from `pool.ntp.org`. `cargo run -p miner-core --example sv2_pool` is a small Stratum V2 pool
  to test against.
- Or [DATUM] (`stratumProtocol` `DATUM`, an esp-miner-rs extension): the miner is its own
  gateway. It takes block templates from a Bitcoin node on the network (RPC host, port, user and
  password of the pool entry) and mines them for a DATUM pool (OCEAN's by default), which splits
  the coinbase into payouts and counts the shares; a block found goes to the node first. The
  templates live in PSRAM, so DATUM needs a module that has it (all Bitaxe boards). Built on
  [datum-client] and [embedded-bitcoin-rpc]; `cargo run -p miner-core --example datum_regtest`
  runs the whole flow on the host against a regtest node and datum-client's test pool, and
  `--example datum_mainnet` has a real node check a job's block without mining it (BIP 23).
- Settings live in the NVS partition with the keys and types of AxeOS: switching between both
  firmwares keeps the WiFi, pools and tuning. WiFi credentials given at build time are only
  defaults.
- Without WiFi, or until it connects, the miner opens the setup access point `Bitaxe_XXXX` (open,
  192.168.4.1, captive portal); a 2 s press of the BOOT button turns it on or off. There it serves
  one plain page, without scripts, with the network settings (hostname, SSID with a scan, password,
  time sync), whose Save restarts the miner onto the network; the API and `/recovery` stay, every
  other page leads to it. Once connected, the miner answers as `<hostname>.local`.
- The firmware updates itself from the update page (an app image, `.bin`), into the other OTA
  partition of the AxeOS partition table. Once Check finds a newer release on GitHub, its
  **Update** button has the device download its own image of it from github.com and install it
  (`POST /api/system/OTA/github`, an esp-miner-rs extension), without the file going through the
  computer.
- An auto-tune (Settings, Auto-tune; an esp-miner-rs extension of the API,
  `/api/system/autotune`) tries the ASICs over a grid of core voltages and frequencies while they
  mine: for each core voltage from the lowest, the frequencies from the lowest upward, each point
  settling a minute and measured ten (hashrate from the chips' counters, board power, J/TH,
  temperatures, the fan's highest duty, nonces in error). A point with too many errors, beyond a
  temperature, power or input voltage limit, or with a chip or hash domain failing ends its core
  voltage; after a chip or hash domain failure the chain starts again at the next core voltage.
  The saved settings never change during the test and come back at its end; the results, kept
  across restarts, show as a heat map of efficiency, where points can be chosen to apply one, or to
  test some again alone, for longer if needed; the test can be extended to more core voltages and
  frequencies, up to 16 of each, its results kept.
- Debug (Logs page) hard resets the ASIC and reads every register address of the chain, twice at
  reset and twice once the chain is brought up, recording the frames sent in between; then the
  chips mine fixed jobs for a minute at difficulty 1, every nonce counted by chip, core and small
  core with the hash counters read before and after, and their cores' registers are read; mining
  then starts again. The device then publishes this debug report itself, over TLS, to
  [esp-miner-rs-debug](https://esp-miner-rs-debug.nebula-miner.workers.dev), where reports are
  public and anonymous: ESP-Miner's register dump document (format 1) with the board, ASIC and
  firmware versions and the core voltage and frequency settings, and since version 2 the cores'
  activity and registers, since version 3 also read right after the hard reset; nothing of the
  user, the network or the pool, and nothing links a report to its device. A device publishes
  each version of the report once (kept in its NVS): its button shows only while the device may
  make one (this version not published yet, the chips mining, the device on the network, no
  auto-tune or self-test running), after a privacy warning, and a firmware with a newer version of
  the report shows it again. No API starts it or reads it.
- The display shows the AxeOS screens: on the SSD1306 OLED (128 × 32) of the boards with the
  original pins, the connection screen, the Bitaxe and OSMU logos, then the URLs, statistics,
  mining and Wi-Fi screens in a loop (the BOOT button moves on); on the ST7789 colour LCD
  (320 × 170) of the NajaDuo and GammaHex, the connection screen then the statistics screen on its
  background. Display timeout, rotation and inversion follow the settings.
- What still differs from AxeOS, on the display and in the web interface, is listed in
  [TODO.md](TODO.md).

## Install

Each [release][releases] has one app image per board, `esp-miner-rs-bitaxe-<number>.bin`, after
the number printed on the board (`esp-miner-rs-bitaxe-601.bin` for a Gamma 601), or after the name of
a NerdAxe (`esp-miner-rs-nerdaxe.bin`, `esp-miner-rs-nerdaxe-gamma.bin`,
`esp-miner-rs-nerdaxe-gaia.bin`). The web interface is in the image: there is no `www.bin` to upload.

- From ESP-Miner: rename the image to `esp-miner.bin`, then upload it as the firmware on the update
  page of AxeOS, which refuses a file of any other name (every version of it). The board keeps
  its settings: both firmwares share them in the NVS.
- From esp-miner-rs: its update page takes the image under any name, and once Check finds a newer
  release, its Update button has the board download its own image. Since 0.5.0, an update needs a
  short press of the BOOT button in the 120 s before (the update page can turn this off).
- Back to ESP-Miner: upload its `esp-miner.bin` on the update page of esp-miner-rs. AxeOS's pages
  come from the `www` partition, which esp-miner-rs leaves as it was, unless a custom web
  interface was uploaded there: then upload ESP-Miner's `www.bin` too.
- From NerdOS, on a NerdAxe: rename the image to `esp-miner-<model>.bin` (`esp-miner-NerdAxe.bin`,
  `esp-miner-NerdAxeGamma.bin` or `esp-miner-NerdAxeGaia.bin`), the only name NerdOS's update page
  takes, then upload it there (with its one-time code when NerdOS asks for one). At its first start
  esp-miner-rs takes NerdOS's Wi-Fi, pools, frequency, core voltage, fan and best difficulty; its
  other settings (profiles, dual pools, alerts, Influx) have no counterpart here. Back to NerdOS:
  the `esp-miner-<model>.bin` of its release on the update page of esp-miner-rs, or its web
  flasher; NerdOS finds its own settings as it left them.

## Architecture

- `firmware/`: the firmware for the ESP32-S3, built from its own directory
  - `board.rs`: the board values, selected by the board feature
  - `vcore.rs`: the core regulator, a TPS40305 moved by a DS4432 DAC, or a TPS546 or a TPS53647
    over PMBus
  - `cooling.rs`: the fans and the ASIC temperature, on an EMC2101, an EMC2103, or an EMC2302 with
    TMP1075 sensors
  - `power.rs`: powers the chips, pauses and resumes them, follows the core voltage and frequency
    of the settings, drives the fan (automatic PID or manual), and on overheat cuts the power,
    then restarts 100 mV and 100 MHz lower once cooled down
  - `asic.rs`: brings the chain up with [bm13xx-rs], feeds it jobs and checks the nonces
  - `autotune.rs`: the auto-tune test, its points applied as runtime overrides of the settings
  - `debug.rs`: the debug report: when it may run, and its publication (the register dump itself is in
    `asic.rs`)
  - `pool.rs`: the pool session, Stratum V1, V2 (`pool/sv2.rs`) or DATUM (`pool/datum.rs`), with
    the primary and fallback pools of the settings
  - `clock.rs`: the time from an SNTP server, for the Stratum V2 certificate
  - `settings.rs`, `flash.rs`: the settings in the NVS partition, on the shared flash
  - `net.rs`: the WiFi station and setup access point, DHCP server, captive DNS and mDNS
  - `web.rs`: the web interface on [picoserve]: the JSON API (`web/api.rs`, `web/patch.rs`), the
    pages (`web/pages.rs`), the setup access point's page (`web/setup.rs`) and the static files
    (`web/assets.rs`, from `firmware/web/`)
  - `ota.rs`: the app partitions, the firmware checksum, updates and the boot partition;
    `release.rs`: an update the device downloads itself from a release on GitHub
  - `stats.rs`, `weblog.rs`: the statistics history, the scoreboard and the text log of the web
    interface
  - `status.rs`: the status the tasks fill in, and `display.rs`: the screens, drawn on the OLED
    (`display/oled.rs`) or on the colour LCD over LCD_CAM and DMA (`display/lcd.rs`), with their
    fonts and images (`display/fonts.rs`, `display/images.rs`)
- `miner-core/`: the hardware independent logic (block header, share check, job book, hashrate
  meter, core voltage, fan PID, coinbase, pool entries, the Stratum V2 client (`sv2`) and SNTP,
  the DATUM jobs and templates (`datum`), the auto-tune grid and its measurement (`autotune`), statistics, scoreboard, JSON, access rules, units, screen carousel and text drawing), tested on
  the host
- `tools/display-assets/`: converts the LVGL fonts and images of ESP-Miner's `main/` (and LVGL's
  `lv_font_unscii_16.c`) into the display assets of the firmware
- drivers: [bm13xx-rs] for the ASICs, [tps546], [emc2101], [emc2103], [emc230x], [tmp1075],
  [ds4432], [ina260] and [ssd1306]

## Setup

### Nix user
`flake.nix` provides everything: the Xtensa `esp` Rust toolchain, `espflash`, `probe-rs` and
`just`. CI builds with it too.
```bash
nix develop
```
or, with [direnv](https://direnv.net), `use flake` in your `.envrc`, next to your machine-specific
values (`WIFI_SSID`, `WIFI_PASSWORD`, `PROBE_RS_PROBE`).

### Other
- install [rust](https://esp-rs.github.io/book/installation/installation.html#rust-installation)
- follow the [espup](https://esp-rs.github.io/book/installation/installation.html#espup) installation guide
    * skip §3.2 "RISC-V Targets Only", as our target is the Xtensa ESP32-S3
    * in §3.3 "RISC-V and Xtensa Targets" you can install only the esp32s3 target: `espup install -t esp32s3`
    * skip §3.4 "std Development Requirements", as we are `#[no_std]`
- install [probe-rs](https://docs.esp-rs.org/book/tooling/debugging/probe-rs.html) if you use the
  `USB-JTAG-SERIAL` peripheral (recommended), or [espflash](https://esp-rs.github.io/book/tooling/espflash.html)

## Build and run

Every build needs exactly one board feature: the number printed on the board (`bitaxe-401`), or
the board name for its latest revision (`bitaxe-supra`, see the table above).

The dev profile can be one or more orders of magnitude slower than release, and may cause issues
with timing-sensitive peripherals of `esp-hal`: use `--release` for anything you flash.

Flashing writes the AxeOS partition table (`firmware/partitions.csv`, 16 MB): the probe-rs runner
and `espflash flash --partition-table partitions.csv` both take it. After an update from the web
interface, the bootloader starts the OTA partition: erase `otadata` (`espflash erase-parts
otadata`) for a newly flashed image to run.

WiFi credentials are optional at build time: they are the defaults of the settings, used until the
network page changes them. Without them, set the WiFi up from the access point.

### Using Just
- set default WiFi credentials if you want: `just WIFI_SSID=my_ssid WIFI_PASSWORD=my_password run gamma`
- `just build gamma` to build esp-miner-rs for the [BitaxeGamma], `just build 401` for a [BitaxeSupra] 401
- `just run gamma` to build, flash and run esp-miner-rs on the connected board
- `just test` to run the `miner-core` tests on the host
- `just display-assets <ESP-Miner>/main <LVGL>/src/font/lv_font_unscii_16.c` to regenerate the
  display fonts and images. The title font holds the letters of NerdQAxe too: first regenerate
  ESP-Miner's `main/images/fonts/ui_font_AngelWish40.c` (in a copy of its `main/`) with
  `lv_font_conv --bpp 1 --size 40 --font main/images/fonts_originals/AngelWish.ttf --format lvgl
  --lv-include lvgl.h --symbols BbitaxeNerdAQ --no-compress --no-prefilter`

### Manually
- `cd firmware`
- `cargo build --release --features=bitaxe-gamma` (with `WIFI_SSID` and `WIFI_PASSWORD` set for
  default credentials)
- `cargo run --release --features=bitaxe-gamma`
- `cargo test` from the repository root runs the `miner-core` tests on the host

### CI builds

CI builds every board number and the NerdAxe boards, and keeps each firmware as an artifact named as
its feature (`esp-miner-rs-bitaxe-601`, `esp-miner-rs-nerdaxe-gamma`): the ELF, for probe-rs or
espflash, and the app image `.bin`, for the update page. These builds have no WiFi credentials: they
start the setup access point. The NerdQAxe boards, which have not run on hardware yet, are built too
(`untested-esp-miner-rs-nerdqaxe-plus`), but are not in the releases.

## Changelog

`CHANGELOG.md` lists the changes of each version and the ESP-Miner commit it is compatible with
(API, settings, updates, accessory port, BLE setup). A change adds its line under `Unreleased` in
its own commit; a release's notes on GitHub are its section.

## License

Licensed under the GNU General Public License, version 3 or (at your option) any later version
(`GPL-3.0-or-later`); see `LICENSE`. [htmx] (`firmware/web/htmx.min.js`) is under the BSD Zero Clause
License (`firmware/web/htmx.LICENSE`).

[releases]:https://github.com/bitaxeorg/esp-miner-rs/releases
[esp-hal]:https://github.com/esp-rs/esp-hal
[embassy]:https://github.com/embassy-rs/embassy
[bm13xx-rs]:https://github.com/GPTechinno/bm13xx-rs
[SRI]:https://github.com/stratum-mining/stratum
[DATUM]:https://ocean.xyz/docs/datum
[datum-client]:https://github.com/GPTechinno/datum-client-rs
[embedded-bitcoin-rpc]:https://github.com/GPTechinno/embedded-bitcoin-rpc
[tps546]:https://github.com/GPTechinno/tps546
[emc2101]:https://github.com/Georges760/emc2101-rs
[emc2103]:https://github.com/Georges760/emc2103-rs
[emc230x]:https://github.com/retroctrl/emc230x
[tmp1075]:https://github.com/JanekGraff/tmp1075-rs
[ds4432]:https://github.com/w3irdrobot/ds4432
[ina260]:https://github.com/therealprof/ina260
[ssd1306]:https://github.com/rust-embedded-community/ssd1306
[htmx]:https://htmx.org
[picoserve]:https://github.com/sammhicks/picoserve
[BitaxeMax]:https://github.com/bitaxeorg/bitaxeMax
[BitaxeUltra]:https://github.com/bitaxeorg/bitaxeUltra
[BitaxeHex]:https://github.com/bitaxeorg/ultraHex
[BitaxeSupra]:https://github.com/bitaxeorg/bitaxeSupra
[BitaxeGamma]:https://github.com/bitaxeorg/bitaxeGamma
[BitaxeGammaTurbo]:https://github.com/bitaxeorg/BitaxeGT
[BitaxeNajaDuo]:https://github.com/bitaxeorg/naja-duo
[BitaxeGammaHex]:https://github.com/bitaxeorg/BitaxeGammaHex
[NerdAxe]:https://github.com/BitMaker-hub/NerdAxe/tree/ultra-500Ghs
[NerdAxeGamma]:https://github.com/BitMaker-hub/NerdAxe/tree/gamma-1,2Ths
[NerdAxeGaia]:https://github.com/BitMaker-hub/NerdAxe/tree/gaia-2,4Ths
[NerdQAxe]:https://github.com/shufps/qaxe
