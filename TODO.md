# TODO

## ESP-Miner: what changed on its `master` since the compatibility commit

esp-miner-rs follows ESP-Miner `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4;
the `ESP-Miner compatibility` line of `CHANGELOG.md`). Checked on 2026-12-26 up to `9e635c8`
(2026-12-23, 54 commits since the compatibility commit; `v2.16.0rc0`, tagged on 2026-12-17 on
`9024420`, holds all but the last two, #2186 and #2179; the last release is still v2.15.4):

- **Pool order** (#2062): the slots are the priority, slot 0 the primary and slot 1 the fallback;
  `prim_idx`/`sec_idx` are migrated at boot (the pools reordered) and erased, and the API has no
  `primaryPoolIndex`/`secondaryPoolIndex` any more (AxeOS moves pool cards up and down). A board
  coming from it reads no index here, so 0 and 1: the same order. esp-miner-rs still writes and
  serves the indexes, which ESP-Miner then migrates.
- **Password** (#1750): `PATCH` `axeosPassword` (64 characters at most, empty turns it off) and
  `authReadRequired`, kept in the NVS as `axeospassword` (the SHA-256 of the password in hex, no
  salt) and `authreadreq`; `/api/system/info` gives `authEnabled` and `authReadRequired` (0 or
  1). With a password, every request but `GET` needs HTTP Basic (any user name), and `GET`, the
  pages and the WebSockets too with `authReadRequired` (a WebSocket also takes `?auth=<base64 of
  user:password>`); not `OPTIONS`, nor anything while the access point is on by the button.
  A 401 has no `WWW-Authenticate` for a request with `X-Requested-With: XMLHttpRequest`, and the
  preflight allows `Authorization` and `X-Requested-With`. To port, since without it:
  - a board coming from ESP-Miner with a password is open to the whole LAN here, without a word;
  - AxeOS's `www.bin` on esp-miner-rs saves a password (unknown settings are ignored, 200) and
    shows it as on, though nothing is protected;
  - the swarm page cannot restart, identify or edit a device with a password (401, no prompt),
    and a scan does not find one with `authReadRequired`.
- **`/api/system/info`**: `display` from the board on i80 displays (`asicDifficulty`,
  #2036, esp-miner-rs already served); `mining_fault`, empty or why the chips mine badly (#2179,
  below), an error on AxeOS's dashboard.
- **NVS**: `boardmodel`, a board model given by hand (#2069); the password's two keys (#1750).
- **Narrow or sparse version masks** (#2179, issues #2176 and #2137): the small cores of a core
  share the versions by bits of the mask that must be adjacent, 4 on the BM1368, BM1370 and
  BM1373 (this one not measured), 3 on the BM1366; with fewer the chips find each nonce 2 to 16
  times (duplicate shares).
  ESP-Miner gives the chips the longest run of adjacent bits of the pool's mask, rolls the others
  in software, takes the job interval from that run, and sets `mining_fault` when no run is long
  enough. esp-miner-rs gives the chips the pool's mask as it is (`asic::send_work`,
  `rolled_versions`), so it has the fault; not with the usual `1fffe000`. The BM1397's midstates
  take any 2 bits, here as there.
- **Chips** (for `re/FINDINGS.md` and bm13xx-rs as much as here): BM1373 small cores 6904
  (#2140), its hash counting number computed (#2113), BM1397/BM1373 core ids decoded whole
  (#2139), bulk register reads kept while responses resynchronize (#2021), job rolling and
  timeouts (#2093), the chips' difficulty simplified (#2036).
- **Stratum**: large SV2 coinbases (#2107), coinbases with very many payouts streamed (#2088);
  BIP 320 rolled version masking (#2041) and SV2 certificate dates against an NTP clock (#2061),
  esp-miner-rs already did; SV2 broadcasts to group channel 0 accepted (#2168), as esp-miner-rs
  (`sv2::Client::ours`). Pools reached over IPv6 first when they have an AAAA record and the
  board an address that reaches it, IPv4 after a session without work, then IPv6 again 5 min
  later (#2105); esp-miner-rs has a link-local address only and asks for A records only.
- **TLS roots** (#2042): ESP-Miner pins curl's Mozilla store of 2026-10-20 (118 roots) after the
  eMudhra incident (compromised intermediate keys), without `emSign ECC Root CA - G3` and
  `AAA Certificate Services`. Nothing to do: the 15 roots of `firmware/certs/` are all in that
  store, neither removed one among them, and the incident's 12 published chains (ESP-Miner's
  `certificates/test/`) all fail `openssl verify` against them, their issuers (AAA Certificate
  Services, emSign Root TLS CA - G3) being no root of ours. The CI moved to ESP-IDF 6.1 (#2175).
- **Other**: mining stopped when the ASIC temperature sensor stops answering (#2058, as
  esp-miner-rs since `bb524c8`), SNTP before Wi-Fi for DHCP option 42 (#2134), a link to
  SoloPool.eu's page of the miner (#2186; esp-miner-rs has no such links).

## Display: what still differs from AxeOS

The screens follow AxeOS (ESP-Miner) except for the following.

### Behaviour

- **Slide animation**: the OLED slides each new screen in from the right as AxeOS does (528 ms);
  the LCD changes at once (AxeOS slides there too, except onto the statistics screen).
- **Rotation**: every rotation on both displays (90° turns the image a quarter turn
  counter-clockwise, as ESP-Miner's, checked side by side in bitaxe-emu). On the LCD turned 90° or
  270°, the statistics screen keeps ESP-Miner's layout: the background centred and cut, the labels
  at their landscape places (ESP-Miner 2.15.4 itself leaves part of that panel unwritten there:
  its offsets stay those of landscape).
- **Display type**: every one of AxeOS's: `NONE` keeps the display off, `SSD1309 (128x64)` and
  the SH1107 types drive those panels. Checked in bitaxe-emu (`BITAXE_EMU_OLED`), the SH1107 side
  by side with ESP-Miner 2.15.4 on the same model (same layout, same reversed image without the
  invert setting); not on a real SH1107, whose wiring to the commons (display offset) the model
  leaves out.

## Web interface: what still differs from AxeOS

The pages are rendered on the device with htmx instead of the Angular app; they follow its layout,
labels and formats, not its exact look.

### Pages

- **Dashboard**: the layout is edited with buttons and drag and drop on a grid of 12 columns
  (order, width, hidden widgets, reset, wide view), where AxeOS's gridstack also sets heights;
  kept in the browser under its own key, as the two formats differ. The Hashrate Registers
  sparklines keep their 30 samples in the page (lost on a reload, as AxeOS's). The chart (drawn
  in the browser, AxeOS's unit groups per axis, legend toggles, a tooltip) is an SVG of lines,
  not Chart.js.
- **Pool**: Save All saves each opened pool (one request each, so certificates fit) then the
  selection, where AxeOS sends one PATCH. TLS (Stratum V1) is TLS 1.3 only, with a P-256 key
  exchange (`embedded-tls`): a pool serving only TLS 1.2 can't be reached (none found so far:
  public-pool serves 1.3); mode 1 trusts 15 common roots, not ESP-IDF's whole bundle; not on the
  `devkit` (its 2.5 MB partitions can't take the 440 KB).
- **DATUM**: shares go at the pool's minimum difficulty only (the gateway gives each miner its
  own vardiff); one coinbase variant (3, up to 6.5 KB); no subsidy-only job while a new block's
  template loads; node over plain HTTP with user and password (no cookie file, no TLS: a node
  behind HTTPS only, such as StartOS's (TLS 1.3, P-256, an Ed25519 server key), needs the TLS
  layer of the pool session kept open across RPC calls, Ed25519 signatures added to its check;
  `embedded-bitcoin-rpc` takes any stream); nothing on the screens or a status
  page about the DATUM session (pool message, prime id, template size, transactions left out).
  Checked against datum-client's test pool, a regtest node, the emulator, and a mainnet node
  (BIP 23 proposal of a job's block, `datum_mainnet`), not yet with real shares on OCEAN. Needs
  PSRAM: not on the `devkit`.
- **Update**: the release check and the integrity check look up `bitaxeorg/esp-miner-rs` on
  GitHub, asset `esp-miner-rs-bitaxe-<board>.bin`, tag `<version>` or `v<version>`; the Update
  button beside a newer release (an esp-miner-rs extension, `POST /api/system/OTA/github`) has the
  device download it itself, checked in bitaxe-emu and on a board (2026-12-09, by the
  maintainer). The custom web interface (`useCustomWWW`, `OTAWWW`) serves a SPIFFS image of
  ESP-Miner's layout (64-byte names); checked with AxeOS 2.14.2's `www.bin`, which runs on the
  API.
- **Swarm**: AxeOS's list and grid views, refresh interval (5–30 s) and edit modal's settings;
  in the grid view the sort is the list view's (no sort control of its own).
- **Logs**: the lines of the firmware's own text log (48 lines), polled every second, not the
  ESP-IDF log stream.

### API

- **Missing data** in `/api/system/info`: IPv6 is the link-local address only, as AxeOS's (no
  SLAAC address), not reached over IPv6 yet (the emulator routes IPv4 only). `cpuUsage` counts
  the executor's tasks, not the radio driver's threads (ESP-Miner's counts every FreeRTOS
  task).
- **Frequency**: a change is ramped live by the firmware (a model of the chips beside the chain,
  frames written between chain calls); bm13xx-chain could do it itself with a `set_hash_freq`
  that also rewrites the hash counting number once version rolling is on, and a live
  `set_ticket_difficulty` (its own ticket difficulty stays at the bring-up's meanwhile; only its
  `nonce-check` feature and helpers the firmware doesn't call read it).

### Mining

- **ASIC difficulty** follows the expected hashrate at each bring-up, as in ESP-Miner.
- **Job rolling**: a Stratum V2 standard job comes again each second with its ntime moved on
  (the chips never re-hash the same headers); ESP-Miner rolls BIP 323 version bits in software
  instead, and gives each job a timeout from the chain's hashrate.
- **BM1397** (Max): midstate jobs are built by the firmware (`miner_core::midstate`, sent
  through the shared UART), checked on the host against ESP-Miner's midstate vector and the
  genesis block; in bitaxe-emu the chip takes them (one every 60 ms) but hashes none, so no
  nonce has come back through this path yet. bm13xx-chain's `send_job` still sends zeroed
  midstates.
- **Pools**: on the fallback, the primary is checked every 30 s with a TCP connection and taken
  back once it answers (then checked half as often each time it fails again, up to 8 min);
  ESP-Miner runs a whole session on the primary beside the fallback's, and switches once it gives
  work.
- **Self-test**: ported, with its screen and long-press reset; in bitaxe-emu it runs to its
  verdict and fails the total hashrate (the emulated chips find no nonce at real rates, as with
  ESP-Miner), so the passing path has not run yet. Not run on hardware, nor from its PSRAM box
  (since 0.4.0).
- **Debug on the BM1397 deafens the chip** (the bm13xx-rs session, from the Max 102's Debug
  report 22, 2026-12-18): `read_cores()` (and the reads at reset) writes `MISC_CONTROL |
  coredump::CORE_READ_RETURNS` (bits 27:24 and 19:16), which on the BM1397 are `BT8D_8_5`,
  `DSCLK_SEL`, `TOPCLK_SEL` and `BCLK_SEL` (the baud clock from PLL3, off): the chip leaves the
  host's baud rate, none of the 589 core reads is answered, nor the write putting `MISC_CONTROL`
  back, and it stays deaf until the next NRST, so the report's `cores`, `coresReset` and
  `nonceProbe` are void on the Max (its register scans and `activity` are good). Fix: skip the
  gate and the BM1366-form reads where `core_read_gate()` is `None`; the BM1397 reads a core
  register in the T17's form instead, one core at a time, `0x3C` = `core << 16 | reg << 8 | 0xFF`
  with bit 31 clear, answered in `0x40`.

### Accessories

- **BAP**, the Bitaxe Accessory Port: ported (`bap.rs`, boards with the original pins), checked in
  bitaxe-emu with a test accessory on `BITAXE_EMU_BAP_PORT`; not yet with a real accessory.
- **BLE setup**: ESP-Miner's service (same UUIDs, fields, commands and statuses), on every board
  but the `devkit`. Checked on the devkit (`--features=devkit,ble`) on 2026-11-23 against a BlueZ
  client: discovery, reads, writes and refusals, every command and status, `APPLY` and `RESTART`,
  the values kept after the restart. Not yet with a phone app, nor on a Bitaxe.

### Board description

- **One image per board**: ESP-Miner runs one image on every board, which it finds from its
  `boardversion` in the NVS (written at the factory) and whose parts the NVS may change
  (`devicemodel`, `asicmodel`, `EMC2101`/`EMC2103`/`EMC2302`, `TPS546`, `DS4432U`, `INA260`,
  `TMP1075`). esp-miner-rs builds an image per board, its parts driver types chosen at build:
  those keys are not read. The board's values the NVS may set are taken, as ESP-Miner does
  (`settings::BoardValues`, read only): `temp_offset`, `power_cons_tgt`, `nominal_voltage`,
  `emc_int_temp`, `emc_ideality_f`, `emc_beta_comp`, `asic_enable`, `plug_sense` (the DC jack's
  sense on GPIO12 of the DAC boards), every `tps546_*` but `tps546_vout_cmd` (an initial output
  the core voltage replaces at power-on, in ESP-Miner too). Checked in bitaxe-emu with values
  written into the NVS of the image. Its other NVS keys, every key of `/api/system/info` and
  `/api/system/asic`, and every HTTP route are esp-miner-rs's too (compared on 2026-11-22 with
  ESP-Miner `master`).

### Network

- **mDNS**: on the LAN (2026-12-09, the four boards on 0.4.0) `<hostname>.local` resolves and
  `avahi-browse` finds the `_http._tcp` service with its TXT records (IPv4). The `_axeos` subtype
  was found by none: edge-mdns 0.8 pointed its PTR at `_axeos.<instance>._http._tcp.local`
  instead of the instance; edge-mdns 0.9 points it at the instance, and `avahi-browse` finds
  the Ultra 202 on `main` through it (2026-12-09). The name check before answering (a one-shot
  query, then `-xxxx` from the MAC on a conflict, as AxeOS) has not met a conflict yet.

### Before a release

- The licences of the fonts, checked on 2026-12-10 (OpenSans Apache 2.0, unscii public domain,
  LVGL MIT):
  - **DigitalNumbers** (the statistics screen's digits): Stephan Ahlf's, SIL Open Font License
    1.1 (s-a/digital-numbers-font). Fine within GPL firmware; its converted glyphs are a
    modified version under the OFL: ship the OFL's text and the copyright with them.
  - **Portfolio 6×8** (the OLED's text): `Mx437_Portfolio_6x8` of VileR's Ultimate Oldschool PC
    Font Pack 2.2, CC BY-SA 4.0, which may go into GPL-3.0 work (one-way compatible): credit it.
  - **Nippo** (the web pages' font, `firmware/web/Nippo-Regular.woff2`, served by the firmware):
    Indian Type Foundry's, free from Fontshare, whose terms forbid redistributing the font files;
    serving it from every image is redistribution. Ask, or replace it with an open font.
  - **Angel Wish** (the LCD's title, `Bitaxe`, and since 2026-12-10 `NerdAxe`, 2026-12-27
    `NerdQAxe`): a commercial corporate licence of Stringlabs Creative Studio to Ben Wilson /
    Bitaxe (`Angel Wish License.pdf` in ESP-Miner): one organisation, no redistribution, no
    conversion to another format without written permission. ESP-Miner converts it for its screens
    too; our NerdAxe and NerdQAxe letters are a conversion of ours, for other brands. Ask Bitaxe
    (Ben Wilson) for written permission, or draw these two titles in an open font.

## Dependencies

- **`rsa` 0.10 with embedded-tls's next release**: `rsa` 0.9 (ours in `firmware/Cargo.toml`, and
  embedded-tls 0.19's through its `rsa` feature) carries the Marvin attack advisory
  (RUSTSEC-2023-0071, GHSA-c38w-74pg-36hr, the repository's first Dependabot alert, 2026-12-09).
  Its vulnerable code is not used: the advisory is about RSA private-key operations, and the
  firmware holds no RSA key, it only verifies signatures. `rsa` 0.10.0 is out (2026-11-08), but
  embedded-tls 0.19, the last on crates.io, takes 0.9; its `main` (embassy-rs/embedded-tls) moved
  to 0.10.0 on 2026-11-10 (`055707693`), its crypto since on `embassy-crypto` by git. Once a
  release carries it, bump embedded-tls and our `rsa` together (the handshake's RSA-PSS check in
  `pool/tls.rs` then follows 0.10's API); ours alone would leave embedded-tls's 0.9 in the lock.
