# TODO

## Display: what still differs from AxeOS

The screens follow AxeOS (ESP-Miner) except for the following.

### Screens not ported

- **Self-test**: results of the factory self-test, and its long-press reset.
- **Firmware update**: file name and progress of an OTA update.

### Behaviour

- **Slide animation**: AxeOS slides each new carousel screen in from the right (128 refresh periods
  / 8).
- **Rotation** 90° and 270°: the OLED takes 0° and 180° only, the LCD turns 180°.
- **Display type**: the setting is kept, the board's display is used.

## Web interface: what still differs from AxeOS

The pages are rendered on the device with htmx instead of the Angular app; they follow its layout,
labels and formats, not its exact look.

### Pages

- **Dashboard**: no layout editing (widgets, wide view), no sensitive-data toggle, no confetti. The
  Hashrate Registers card shows each domain's hashrate over the last 5 s with a marker at its
  nominal rate, not AxeOS's sparkline history. The chart is drawn on the device: hashrate and
  ASIC temperature only, no series choice, no tooltips.
- **Pool**: one pool saved at a time, no TLS or certificate, no quick links to the pool
  dashboards. Stratum V2: the chips roll the version of a job whose pool forbids it (only
  logged); AxeOS sends that job without version rolling. A standard-channel job goes to the chips once: a
  chip has swept all it will sweep of a job after its "version epoch" (`2^16 / sub-cores × 2 ×
  HASH_COUNTING_NUMBER / 25 MHz`, as measured on stock chains; about 210 s for one BM1370 at
  525 MHz, about 35 s for the six of a GammaHex) and then hashes the same headers again, so the
  job should be sent again with ntime + 1 each epoch until the pool's next job.
- **DATUM**: shares go at the pool's minimum difficulty only (the gateway gives each miner its
  own vardiff); one coinbase variant (3, up to 6.5 KB); no subsidy-only job while a new block's
  template loads; node over plain HTTP with user and password (no cookie file, no TLS: a node
  behind HTTPS only, such as StartOS's, needs a TLS 1.3 layer under the node socket,
  `embedded-tls`; `embedded-bitcoin-rpc` takes any stream); nothing on the screens or a status
  page about the DATUM session (pool message, prime id, template size, transactions left out).
  Checked against datum-client's test pool, a regtest node, the emulator, and a mainnet node
  (BIP 23 proposal of a job's block, `datum_mainnet`), not yet with real shares on OCEAN. Needs
  PSRAM: not on the `devkit`.
- **Update**: no GitHub release check, no firmware integrity check against the release (the
  checksum endpoint exists), no custom web UI (`useCustomWWW`, `OTAWWW`: the pages are part of the
  firmware).
- **Swarm**: list view only, no sorting, no edit modal for the other devices, no family colours.
- **Theme**: 20 accent colours instead of 50.
- **Logs**: the lines of the firmware's own text log (48 lines), polled every second, not the
  ESP-IDF log stream.

### API

- **WebSockets** `/api/ws` (logs) and `/api/ws/live` (live data): not implemented; the pages poll.
- **Missing data** in `/api/system/info`: rejected share reasons, the per-chip `errorCount` of
  `hashrateMonitor`, coinbase outputs, value and payout
  status, pool banner, share batching, CPU usage, heap statistics beyond the free heap, reset
  reason, IPv6, total uptime across reboots (= uptime), power and hardware faults, second fan.
- **Statistics**: 300 samples taken at the data logging interval; AxeOS keeps 720, sampled every
  second and thinned.
- **Hostname**: applied at the next restart; AxeOS applies it at once.
- **Frequency and voltage** changes apply at once by bringing the chips up again, or by powering
  them again for the voltage; AxeOS changes them without interrupting.
- **NTP** time sync: the setting is kept, not used; the time is only taken from `pool.ntp.org`
  for a Stratum V2 pool with an authority public key.

### Network

- **mDNS**: answers `<hostname>.local` only; AxeOS also announces `_http._tcp` with its TXT
  records, and renames itself on a name conflict.
- **Setup access point**: goes off when the station gets an address, even with a client connected
  to it.

### Before a release

- Check the licences of the converted fonts: DigitalNumbers, AngelWish and portfolio 6×8
  (OpenSans is Apache 2.0, unscii public domain, LVGL MIT), and of the Nippo font of the web pages.
- Run it on hardware: nothing of the web interface, settings storage, OTA or access point has run
  on a board yet.
