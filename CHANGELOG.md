# Changelog

All notable changes to esp-miner-rs are in this file. A change adds its line under `Unreleased`
in the commit that makes it; a release names that section after its version, and the release on
GitHub takes the section as its notes.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Each version names the ESP-Miner commit it is compatible with: the AxeOS API and its web interface
(`www.bin`), the settings in the NVS, the partition table and the firmware updates, the accessory
port (BAP) and the BLE setup service. A board moves between the two firmwares with its settings,
and the clients of the API (AxeOS, the swarm, apps) work with both.

<!-- next-header -->
## Unreleased - ReleaseDate

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- New boards, to build from the source until they have run on hardware: the NerdQAxe+ and the
  NerdQAxe++ up to its revision 6. They take NerdOS's settings at their first start, as the NerdAxe
  boards do.
- The NerdAxe boards go by their name alone, without the numbers 5204, 5601 and 6201 this firmware
  gave them: their images are `esp-miner-rs-nerdaxe.bin`, `esp-miner-rs-nerdaxe-gamma.bin` and
  `esp-miner-rs-nerdaxe-gaia.bin`, and their `boardVersion` is empty. A NerdAxe on an earlier version
  does not find its new image by itself: upload it once on its update page.

## 0.12.1 - 2026-12-27

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- A board set above 787.5 MHz now really runs at that frequency, where its chips stayed at
  787.5 MHz. At the same settings it draws and heats more than before: check its core voltage and
  its cooling before updating. Below 787.5 MHz, a change of frequency could stop a little short too
  (517.5 MHz for 525). A frequency the chips cannot make gives the closest one they can (941.67 MHz
  for 940).
- Stratum V1: the shares are counted on the pools that add a field to their answers, such as
  Mining-Dutch, where they stayed pending; a notification with an extra field is no longer dropped.
- Stratum V1: a line of deeply nested JSON from the pool is dropped, where it could overflow the
  stack and restart the device.
- The home page and the API (`actualFrequency`) show the frequency the chips really run at
  (941.6667 MHz), where they showed the one asked for (940 MHz).

## 0.12.0 - 2026-12-26

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- Stratum Local: update `stratum-local` to 0.5.2 and reuse its job validation and coinbase streaming
  helpers.
- Stratum Local: a job received twice, or older than the last one for the same block, is ignored.
- Wi-Fi (esp-radio 1.0.0-rc.0): after the board loses its network, it gets an address again when
  the network comes back, and a phone joining its setup access point gets one, where frames sent
  while disconnected could block every later one until a restart. Its radio sends at up to 20 dBm,
  where it was held to 5 dBm.
- The fallback pool of a device never set up is P2Poolv2's public Testnet5 pool, in place of
  solo.ckpool.org. A device whose pools are saved keeps them.
- On the boards of several chips, the chips no longer return the same nonces twice while their
  frequency rises, which pools refused as duplicate shares.
- Core Diagnosis: a chip whose cores' first answers are all lost is read again, where it was shown as
  not answering.
- A byte received badly from the chips no longer brings the whole chain up again: its frame is
  dropped, unless more than ten errors come in ten seconds.
- Auto-tune: a point that fails with a chain error is tested again once before the higher
  frequencies of its core voltage are skipped.
- Auto-tune: once a test has ended, points chosen on its map, or its five best, can be tested again
  alone, each measured for the time asked (`POST /api/system/autotune/retest`); the other points
  keep their results. A click on a point chooses it, an Apply button then applies it.
- Auto-tune: a test that has ended can be extended to lower or higher core voltages and frequencies
  (`POST /api/system/autotune/extend`), its results kept: only the points added are tested, and
  those a stopped test had left. An axis takes up to 16 values, 10 before.

## 0.11.0 - 2026-12-18

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- Core Diagnosis, Weak Cores (the BM1368 and BM1370 boards): the cores the last diagnosis found in
  error can run on a second clock 12.5 MHz below the chip's, with as many healthy cores slowed in
  each other hash domain so that the domains' supply tiers stay balanced. A diagnosis tries it and
  keeps it only when the chip's errors fall by a quarter and its nonces do not; a hash domain that
  stops drops it. Kept, it comes back after each start of the chips at that frequency
  (`POST /api/system/cores/tune` and `/untune`, `tuning` in `GET /api/system/cores`).
- Debug no longer restarts the device as it publishes a report whose cores' activity found no
  memory (on the six-chip boards).
- The heap takes 1 MiB of the PSRAM instead of 384 KiB, so that a debug report keeps every section
  on every board (on the six-chip boards the cores' activity and registers did not fit); DATUM's
  templates have 640 KiB less.
- Debug publishes version 4 of the debug report, also on a device that published version 3: it
  adds which bits of a nonce name the chip that found it, each chip mining fixed jobs alone at its
  own address, then the first chip at other addresses and nonce offsets. Mining stops for four to
  six minutes.
- The Max (BM1397) gets a new job every 35 ms instead of 60: each of its 168 cores has swept its
  part of a job's nonces in 39.5 ms at 425 MHz, and found the same nonces again until the next
  job, a third of its work, which pools reject as duplicate shares.
- The Max (BM1397) starts its cores with a shorter clock delay (`bm1397` 0.6.1), with which more
  of them hash at 425 MHz: about 215 GH/s instead of 120 on a Max 102.
- The BM1370 boards ramp above 550 MHz as below it, 400 ms a step instead of 2.7 s (`bm1370`
  0.6.0), so they reach a higher frequency sooner.
- Auto-tune: a new limit, the least hashrate of a point in % of what its frequency should give
  (70 % by default, `minHashrate`): a point measured under it fails, which ends its core voltage's
  row (`lowHashrate`), cores having stopped at a core voltage too low for them.
- Auto-tune: the point being measured shows in its cell the efficiency, hashrate and power
  measured so far.
- Max: the chip is brought up at 1450 mV at least, then its core voltage comes down to the
  settings': it hashes with the cores its bring-up's voltage woke, all of them at 1450 mV, about
  three quarters at 1400 mV (a Max at 1400 mV went from 206 to 255 GH/s of its 269).
- Max: a new frequency brings the chip up again at it, and the auto-tune brings it up at every
  point, instead of a live ramp, after which its cores hashed less.
- Max: while the auto-tune runs its points, the chip reports its nonces at difficulty 8 instead
  of 64, so that the hashrate it measures from them is less noisy (about 2 % in 5 minutes
  instead of 6 %).
- Max: the auto-tune may test from 300 MHz and up to 1550 mV, beyond the settings' options; its
  default test stays within them.
- Auto-tune: at its end the chips are brought up again at the settings' core voltage before their
  frequency rises, so that cores a point left stopped hash again (a Max came back at 20 GH/s of
  its 206).
- The boards that read the chip temperature from the chip's own diode (Ultra 207, Supra 402 and
  403, the Gammas, GammaDuo, GammaTurbo, NajaDuo, GammaHex, NerdAxe Gamma and Gaia) show no
  temperature while the chips are paused, cool down after an overheat or are brought up, where
  they showed a meaningless reading up to 127.9 °C with a high temperature warning; the fan keeps
  its duty meanwhile instead of following it, and the accessory port sends -1 as ESP-Miner does.
- An EMC2101 chip diode reading of 127 °C or more counts as no reading.
- After a pause or an overheat, the fan starts again at 70 % until the chips report a temperature,
  as at boot.
- A hash domain that stops after a pause or an overheat is brought back at once, where it waited
  10 minutes after the last time one was.
- A Stratum V1 pool's suggested difficulty is also sent as `mining.suggest_difficulty` once
  authorized, as ESP-Miner does: public-pool and other pools read only that, and kept their own
  starting difficulty (100,000 on public-pool).
- The Max offers 300 to 375 MHz in its settings, so a frequency there no longer brings the
  dashboard's low frequency warning (AxeOS's too), and its default auto-tune covers them.
- After an overheat the frequency comes down no lower than the lowest one the settings offer,
  where it stopped at 400 MHz, and neither it nor the core voltage is ever raised by it.
- The Max (BM1397) gets the Core Diagnosis (`bm1397` 0.6.2): each core's good nonces at
  difficulty 1 are counted, which finds its dead and slow cores, drawn in four rows of 42; its
  cores have no hit count to read, so their errors and hash clocks are not measured (`coreCounts`
  false in `GET /api/system/cores`). The page gives a core's hits a second at the frequency set,
  where it said two whatever the chip.
- `/api/system/info` gives `projectName`, `esp-miner-rs`.
- Stratum Local (`stratum-local` 0.5): a job whose outputs pay less than the block's value, the
  rest left as fees, is taken, where it was refused.

## 0.10.0 - 2026-12-15

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- The 1-minute hashrate no longer reads up to 17 % low, switching between two levels: each
  hashrate is the hashes counted divided by the time they were counted in (the 10-minute and
  1-hour ones read up to 0.8 % and 1.7 % low).
- The dashboard chart no longer offers the series of a sensor the board lacks (ASIC Temp 2, VR
  Temp, Fan 2 RPM), which it drew at 0 while the statistics are off.
- A Stratum V1 pool that says nothing for 30 s before its first job, or for 3 minutes after, or
  that refuses `mining.configure`, `subscribe` or `authorize`, ends the session at once (it held
  up to 5 minutes before), so the fallback pool takes over sooner; a session counts as working for
  the failover from its first job, as ESP-Miner's (#2164).
- The scoreboard is stored as ESP-Miner stores it, its nonces and version bits in decimal (they
  were in hexadecimal, so a board moving between the two firmwares lost or garbled its scoreboard),
  and a new best nonce rewrites only the slot of the one it pushes out; a scoreboard saved by an
  earlier esp-miner-rs is read and saved again in decimal.
- A best nonce whose job ID or extranonce2 is longer than 31 characters is kept with their first
  31, the most ESP-Miner reads; a job ID longer than 32 was stored empty, and either field of
  32 characters made the entry unreadable by ESP-Miner.
- The statistics history (`/api/system/statistics`, the dashboard's chart) is sent as it is
  written, a few samples at a time, instead of being built whole in memory first: once the history
  was full, about 12 minutes after a start, the reply took up to 128 KiB, and a dashboard left open
  could restart the board on an out-of-memory panic.
- The first pool session after a start no longer fails with `ConnectionReset`, 2 s lost: the pool
  connects once the setup access point is off and the station has connected again (turning the
  access point off restarts the radio).
- A start no longer hashes the whole firmware image (about 2 s with the flash held) to tell
  whether the firmware changed: it reads the SHA-256 appended to the image; the Update page's
  Verify computes the image's hash once and keeps it.
- A pool session over TLS no longer overflows the stack, which froze the board once the pool's
  certificate was checked.
- The web interface serves 8 connections at once instead of 4 and closes idle ones sooner:
  AxeOS's swarm, its Edit above all, and several open pages were refused a connection once the
  four were taken.
- The swarm reads the device list AxeOS leaves in the browser (a board coming from ESP-Miner
  showed `[object Object]`), and no longer lists a device twice under its name and its address.
- SHA-256 and SHA-512 run on the chip's SHA accelerator, SHA-1 in a loop: the firmware image is
  70 KB smaller, and the Update page's Verify takes 0.8 s instead of 1.8 s.
- The web interface has AxeOS's favicon (the browser asked for one and got a 404).
- The firmware is built for size: its image is about 1.1 MB smaller (2.8 MB on the Ultra 202,
  3.9 MB before), at the same hashrate and CPU load, so an update downloads and writes faster.

## 0.9.0 - 2026-12-14

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- BM1370 boards: the supply voltage of each hash domain (the chip's core supply is four tiers in
  series, one per domain) on the dashboard's Hashrate Registers, in the Core Diagnosis beside each
  domain's errors, and in the log line of a hash domain that stopped.
- BM1370 boards: a hash domain that stops is brought back up in about 10 s instead of a minute when
  its supply voltage has collapsed, which also ends an auto-tune point sooner.
- Stratum Local follows the protocol more strictly (mutatrum's #2): a share keeps the target of its
  job when the pool changes the difficulty, a job that breaks the protocol's rules is refused, a
  malformed message ends the session, a payout address on another network than the pool's is
  refused, and the shares found while 16 await the pool's answer wait instead of being dropped.
- Stratum Local: a pool that refuses the credentials is not tried again until the pool settings
  change, and the fallback pool, when there is one, takes its place.
- Core Diagnosis: the cores that have fewer small cores than the others (cores 15 and 127 of the
  BM1370, 111 of the BM1366, 79 of the BM1368) are judged by their share of a core's hits, where a
  long diagnosis called them slow.

## 0.8.0 - 2026-12-10

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- Debug publishes version 3 of the debug report, also on a device that published version 2: the
  chips' core registers are read right after the hard reset too, before the init writes them,
  then written with test values and read again (the reset before the init undoes them).
- Dashboard: a warning when the pool's coinbase pays the miner nothing, or less than 95 % of its
  value, as ESP-Miner's; the pool form's Share Warning turns it off, and its Decode Coinbase Tx
  the coinbase's reading, both as in ESP-Miner.
- Core Diagnosis (Settings, the BM1366, BM1368 and BM1370 boards): checks each core of the ASIC
  while it mines, for 30 s to 10 min, its hits, its errors and its hash clock, and points out the
  cores in error, slow, dead or off clock, on a grid of the chip's hash domains.
- An overflow of the ASIC serial line's receive buffer no longer brings the chips up again: the
  frames it broke are dropped and mining goes on.

## 0.7.0 - 2026-12-10

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- The NerdAxe boards of BitMaker, on a LilyGO T-Display-S3: NerdAxe (`nerdaxe-5204`, BM1366),
  NerdAxe Gamma (`nerdaxe-5601`, BM1370) and NerdAxe Gaia (`nerdaxe-6201`, BM1373), 5000 plus the
  number of the Bitaxe each is closest to; not run on hardware yet. Their release images are
  `esp-miner-rs-nerdaxe-<number>.bin`; their setup access point, Bluetooth name, mDNS name and
  screen say NerdAxe. A board coming from NerdOS takes its Wi-Fi, pools, frequency, core voltage,
  fan and best difficulty at its first start, and runs no self-test.
- Debug publishes version 2 of the debug report, also on a device that published version 1: after
  the register dump the chips mine fixed jobs for a minute at difficulty 1, their nonces counted
  by chip, core and small core with their hash counters read before and after, then their cores'
  registers are read; mining stops about 70 s longer, two to three minutes in all.
- A board whose settings hold no pool slot takes the pools and the frequency of the individual
  keys (`stratumurl`, `asicfrequency`…) at its first start: from NerdOS's C++ predecessor, or
  from ESP-Miner before its pool slots; checked on a NerdQAxe+ (its pool, 490 MHz, its best
  difficulty).

## 0.6.0 - 2026-12-10

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- Stratum Local (protocol `SL`, `stratum-local://`, port 3332), mutatrum's protocol between home
  miners and a Bitcoin node of their network: the miner builds the coinbase, paying what the
  template leaves to the pool's `payoutAddress` and carrying its `graffiti` (the fields of
  mutatrum's ESP-Miner fork), its merkle roots hashed by the chip's SHA accelerator; over TCP,
  as the protocol is made for the local network.
- bm13xx-rs 0.5 (`bm1372` 0.6.0, `bm13xx-chain` 0.5.1): the NajaDuo's hash counting number from
  the chips' address interval, each batch sweeping about 5 times more nonces; PLL0 written with its
  `LOCKED` bit clear.
- Debug and the Update button: when the server cannot be reached, the message tells whether its
  name was not resolved or the connection failed, and the log gives the error and the address;
  a pool's connection error in the log gives the address too.
- Auto-tune: each point shows the fan's highest duty during its measurement (since the limits
  applied, for a failed point), in its square and its tooltip, and `/api/system/autotune` gives it
  as `fanMax`; the results saved before still read, their fan unknown.

## 0.5.0 - 2026-12-09

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- Self-test: the GammaTurbo 801 passes with up to 10 W above its 36 W power target instead of 3 W,
  as ESP-Miner's `master`.
- mDNS: the `_axeos` service subtype points at the board's web interface, so that a browser of
  `_axeos._sub._http._tcp` finds it (`edge-mdns` 0.9).
- The block height of the coinbase is read for heights 1 to 16 too, which BIP 34 writes `OP_1` to
  `OP_16` (the first blocks of a new regtest chain), as ESP-Miner's `master`.
- Pool page: a Stratum V1 pool without TLS outside the local network shows a warning, and
  `/api/system/info` gives each pool's `stratumInsecure`, as ESP-Miner's `master`.
- The API's check of a page's `Origin` refuses a page served from a public IPv6 address, which it
  took for a local name (no dots), and accepts `*.localhost` names.
- Swarm: the total hashrate and power count only the devices that hash, the total of devices
  tells how many hash, are idle, paused or offline, and the others are dimmed, as ESP-Miner's
  `master`.
- Firmware and web interface updates, uploaded or downloaded from a release, and boot partition
  changes need a short press of the BOOT button in the 120 s before, as ESP-Miner's `master`; on
  by default, also on a board updated to this version. The Update page shows whether updates are
  open and turns it off (its "Require a button press for updates", which needs a press itself);
  `/api/system/info` gives `otaButtonRequired` and `otaUnlockRemaining`.
- DATUM: the coinbase writes the block heights 1 to 16 as BIP 34 wants them, `OP_1` to `OP_16`,
  so that the first blocks of a new regtest chain are valid (`datum-client` 0.1.1).

## 0.4.0 - 2026-12-09

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- Update page: once Check finds a newer release, its Update button has the device download its
  firmware from github.com itself and install it, without the file going through the computer;
  the upload stays.
- `/api/system/info` reports a firmware update as it goes (`isFirmwareUpdate`,
  `firmwareUpdatePercent`, `firmwareUpdateStatus`, as ESP-Miner's `master`).
- When the handling of a panic panics in turn, the next start still reports the first panic's
  location and backtrace, instead of the second panic's.
- Auto-tune: a frequency both less efficient and slower at a core voltage than at the one below
  that passed is not tested at the higher ones; while its efficiency or its hashrate improves,
  they are still tested.
- No false overheat when the chain is brought up again (by the auto-tune, or after a stopped hash
  domain): the chips' temperature counts only once they run, and above 75 °C three seconds in a
  row. A Gamma read up to 95.9 °C for an instant, which cut its power and saved its settings
  lower, the fan in manual.
- More room on the stack, 47 KiB instead of 39 KiB on a Gamma (the Debug publication and the
  self-test run from PSRAM), and a Stratum V1 session over TLS needs 39 KiB of it instead of 53:
  0.3.0 overflowed it there, and had 2 KiB to spare when the setup page saved the settings.

## 0.3.0 - 2026-12-09

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- Restart the chain when a hash domain stops while the others of its chip go on, at most every
  10 minutes.
- Try the I2C parts again at boot, and report one that never answers as a hardware fault instead
  of panicking.
- Auto-tune (Settings): the efficiency of the chips over a grid of core voltages and frequencies,
  shown as a heat map, the results kept across restarts and a point applied with a click.
- The setup access point serves one plain page with the network settings, without scripts; the
  API and `/recovery` stay there.
- Licensed under GPL-3.0-or-later instead of MIT OR Apache-2.0.
- Debug (Logs page): the ASIC hard reset and all its registers read, then published by the board
  itself, anonymously, to esp-miner-rs-debug, once for each version of the debug report (1: the
  register dump).

## 0.2.0 - 2026-12-07

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- The heap takes 256 KiB of PSRAM after the internal RAM: a board whose setup Bluetooth runs can
  still be set up and save its settings.
- The pool form shows only the fields of the chosen protocol.
- `stratum-v1` 0.6 with a 16 KiB line buffer in PSRAM: pools whose coinbase pays many addresses
  (Hydrapool) work.

## 0.1.1 - 2026-11-30

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

- A firmware update takes the flash for each sector instead of the whole upload, so the web
  interface keeps answering during it; one update at a time.

## 0.1.0 - 2026-11-30

ESP-Miner compatibility: `master` at `f819fe6` (2026-11-17, `v2.15.2rc0-62`, after v2.15.4).

First release.

- Boards: Max 102; Ultra 201, 202, 204, 205, 207; Hex 302, 303; Supra 400 to 403; Gamma 600 to
  603; GammaDuo 650; SupraHex 701, 702; GammaTurbo 801; NajaDuo 1201; GammaHex 1300; and a bare
  ESP32-S3 module (`devkit`).
- The chips driven with bm13xx-rs, the hashrate from their hash counters, the frequency ramped
  live, version rolling, BM1397 midstates.
- Pools: Stratum V1, over TLS too, Stratum V2 (standard and extended channels), and DATUM with a
  Bitcoin node of the network; a fallback pool.
- AxeOS's API and a web interface of the same pages, the settings shared with ESP-Miner in the NVS,
  firmware and `www.bin` updates, a custom web interface, `/recovery`, the setup access point.
- The OLED and LCD screens of AxeOS, the self-test, the accessory port (BAP), the BLE setup,
  statistics and the scoreboard.
- After a panic the board restarts and logs its message, location and backtrace.
- A firmware update shorter than announced or whose SHA-256 does not match is refused.
- The Update page checks for releases and verifies the running firmware against its release.
