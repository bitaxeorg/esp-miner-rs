#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]
#![recursion_limit = "512"]
// A devkit compiles the board code without running it.
#![cfg_attr(feature = "devkit", allow(dead_code, unused_imports))]

extern crate alloc;

mod asic;
mod autotune;
#[cfg(not(any(feature = "pins-color", feature = "devkit")))]
mod bap;
#[cfg(feature = "ble")]
mod ble;
mod board;
mod button;
mod clock;
mod cooling;
mod cores;
mod coretune;
mod cpu;
mod debug;
#[cfg(any(feature = "display-oled", feature = "display-st7789"))]
mod display;
mod flash;
#[cfg(feature = "lab")]
mod lab;
mod net;
mod ota;
mod pool;
mod power;
mod release;
mod selftest;
mod settings;
mod sha;
mod stats;
mod status;
mod system;
mod vcore;
mod web;
mod weblog;

use defmt_rtt as _;
use embassy_embedded_hal::shared_bus::asynch::i2c::I2cDevice;
use embassy_executor::Spawner;
use embassy_net::{Runner, StackResources};
use embassy_sync::{blocking_mutex::raw::NoopRawMutex, mutex::Mutex};
use embassy_time::{Duration, Timer};
use esp_alloc as _;
use esp_hal::{
    clock::CpuClock,
    gpio::{Level, Output, OutputConfig},
    i2c::master::I2c,
    rng::Rng,
    time::Rate,
    timer::timg::TimerGroup,
    uart::{self, Uart},
};
use esp_radio::wifi::{Config, ControllerConfig, Interface, WifiController};
use picoserve::AppBuilder;
use static_cell::StaticCell;

esp_bootloader_esp_idf::esp_app_desc!();

// When you are okay with using a nightly compiler it's better to use https://docs.rs/static_cell/2.1.0/static_cell/macro.make_static.html
macro_rules! mk_static {
    ($t:ty,$val:expr) => {{
        static STATIC_CELL: static_cell::StaticCell<$t> = static_cell::StaticCell::new();
        #[deny(unused_attributes)]
        let x = STATIC_CELL.uninit().write($val);
        x
    }};
}

#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);
    // every SHA-256 runs on the accelerator
    sha::init(peripherals.SHA);

    // PSRAM, on the modules that have it: a DATUM session keeps its block templates there.
    let psram = mk_static!(
        esp_hal::psram::Psram,
        esp_hal::psram::Psram::new(peripherals.PSRAM, esp_hal::psram::PsramConfig::default())
    );
    let psram = match psram.raw_parts() {
        (_, 0) => None,
        (start, size) => {
            defmt::info!("PSRAM: {} KiB", size / 1024);
            system::set_psram_size(size);
            // mapped for the firmware's whole life, and used by nothing else
            let memory = unsafe { core::slice::from_raw_parts_mut(start, size) };
            memory.fill(0);
            Some(memory)
        }
    };

    // The heap: the RAM the second-stage bootloader used, free once the application runs, and
    // part of the data RAM, whose rest is the main stack. The stratum client alone takes 26 KiB
    // of stack when it parses a message.
    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 64 * 1024);
    esp_alloc::heap_allocator!(size: 40 * 1024);
    // the statistics first, at the start of the PSRAM (else on the heap)
    let psram = stats::init(psram);
    let psram = system::add_psram_heap(psram);

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0);

    flash::init(peripherals.FLASH).await;
    settings::load().await;
    autotune::load().await;
    cores::load().await;
    coretune::load().await;
    web::www::init().await;
    let (uptime, hi, lo) = settings::with(|s| (s.total_uptime, s.cum_hashes_hi, s.cum_hashes_lo));
    system::init_totals(uptime, hi, lo);
    if let Some(panic) = system::take_panic() {
        if panic.message.is_empty() {
            crate::wlog!(
                Error,
                "system",
                "restarted after a panic, whose message could not be kept"
            );
        } else {
            crate::wlog!(
                Error,
                "system",
                "restarted after a panic: {}",
                panic.message
            );
        }
        if panic.nested > 0 {
            crate::wlog!(
                Error,
                "system",
                "{} more panic(s) while it was handled",
                panic.nested
            );
        }
        let mut pcs = heapless::String::<120>::new();
        for pc in &panic.pcs {
            let _ = core::fmt::Write::write_fmt(&mut pcs, format_args!(" {pc:08x}"));
        }
        crate::wlog!(Error, "system", "panic at {}", panic.location);
        crate::wlog!(Error, "system", "backtrace{}", pcs);
    }
    ota::confirm().await;
    ota::check_firmware_change().await;
    #[cfg(feature = "lab")]
    crate::wlog!(
        Warn,
        "lab",
        "lab build: POST /api/lab/chain writes the chips' registers, not for production"
    );

    // The BOOT button (GPIO0, active low): held at boot, it starts the self-test; then it moves
    // the status screens on.
    let button = esp_hal::gpio::Input::new(
        peripherals.GPIO0,
        esp_hal::gpio::InputConfig::default().with_pull(esp_hal::gpio::Pull::Up),
    );
    Timer::after_millis(1).await;
    let self_test = if cfg!(feature = "devkit") {
        None
    } else {
        selftest::init(button.is_low())
    };
    spawner.spawn(web::restart_task().unwrap());
    spawner.spawn(stats::stats_task().unwrap());
    spawner.spawn(autotune::autotune_task().unwrap());

    // Power on I2C0 (SDA GPIO47, SCL GPIO48, or GPIO44 and GPIO43 on the boards with the colour
    // display): the core regulator (see `vcore`) and the fan controller, which also reads the
    // ASIC temperature (see `cooling`).
    // A devkit has none of these, nor the ASIC chain.
    #[cfg(not(feature = "devkit"))]
    static I2C_BUS: StaticCell<Mutex<NoopRawMutex, I2c<'_, esp_hal::Async>>> = StaticCell::new();
    #[cfg(not(feature = "devkit"))]
    let i2c_bus = {
        let i2c = I2c::new(
            peripherals.I2C0,
            esp_hal::i2c::master::Config::default().with_frequency(Rate::from_khz(400)),
        )
        .unwrap();
        #[cfg(not(feature = "pins-color"))]
        let i2c = i2c
            .with_sda(peripherals.GPIO47)
            .with_scl(peripherals.GPIO48);
        #[cfg(feature = "pins-color")]
        let i2c = i2c
            .with_sda(peripherals.GPIO44)
            .with_scl(peripherals.GPIO43);
        I2C_BUS.init(Mutex::new(i2c.into_async()))
    };
    #[cfg(not(feature = "devkit"))]
    {
        // DS4432 (core voltage) and INA260 (input power). The regulator enable (PWR_EN, GPIO10) is
        // active low: off until the power task has set the core voltage. The core voltage is read
        // on ADC1 (GPIO2), calibrated.
        #[cfg(feature = "vcore-dac")]
        let vcore = {
            use esp_hal::analog::adc::{Adc, AdcCalCurve, AdcConfig, Attenuation};
            // driven off first, whatever answers on the bus
            let enable = Output::new(peripherals.GPIO10, Level::High, OutputConfig::default());
            match i2c_part("INA260", || {
                ina260::AsyncINA260::new(I2cDevice::new(i2c_bus))
            })
            .await
            {
                Some(monitor) => {
                    let mut adc_config = AdcConfig::new();
                    let adc = adc_config
                        .enable_pin_with_cal::<_, AdcCalCurve<_>>(
                            peripherals.GPIO2,
                            Attenuation::_11dB,
                        )
                        .and_then(|pin| {
                            Adc::new(peripherals.ADC1, adc_config)
                                .map(|adc| (adc.into_async(), pin))
                        })
                        .inspect_err(|e| defmt::error!("core voltage ADC unavailable: {}", e))
                        .ok();
                    Some(vcore::Vcore::new(
                        ds4432::AsyncDS4432::with_rfs(
                            I2cDevice::new(i2c_bus),
                            Some(board::DS4432_RFS0_OHM),
                            None,
                        )
                        .unwrap(),
                        monitor,
                        enable,
                        // the DC jack's sense
                        esp_hal::gpio::Input::new(
                            peripherals.GPIO12,
                            esp_hal::gpio::InputConfig::default(),
                        ),
                        adc,
                    ))
                }
                // GPIO10 keeps driving its high level once `enable` goes: the regulator stays off
                None => None,
            }
        };
        // TPS546 over PMBus, off until the power task has configured it, and on some boards an ASIC
        // power enable (GPIO10; the NerdAxe Gaia's chip LDOs on GPIO12) active high, off until then
        // too.
        #[cfg(feature = "vcore-tps546")]
        let vcore = Some(vcore::Vcore::new(
            I2cDevice::new(i2c_bus),
            #[cfg(all(feature = "asic-enable", not(feature = "nerdaxe-gaia")))]
            Some(Output::new(
                peripherals.GPIO10,
                Level::Low,
                OutputConfig::default(),
            )),
            #[cfg(feature = "nerdaxe-gaia")]
            Some(Output::new(
                peripherals.GPIO12,
                Level::Low,
                OutputConfig::default(),
            )),
            #[cfg(not(feature = "asic-enable"))]
            None,
        ));
        // TPS53647 over PMBus, its enable (PWR_EN, GPIO10) and the one of the chips' LDOs (LDO_EN,
        // GPIO13) active high, both off until the power task has configured it.
        #[cfg(feature = "vcore-tps53647")]
        let vcore = Some(vcore::Vcore::new(
            I2cDevice::new(i2c_bus),
            Output::new(peripherals.GPIO10, Level::Low, OutputConfig::default()),
            Output::new(peripherals.GPIO13, Level::Low, OutputConfig::default()),
        ));
        #[cfg(feature = "fan-emc2101")]
        let cooling = i2c_part("EMC2101", || {
            emc2101::AsyncEMC2101::new(I2cDevice::new(i2c_bus))
        })
        .await
        .map(cooling::Cooling::new);
        #[cfg(feature = "fan-emc2103")]
        let cooling = i2c_part("EMC2103", || {
            emc2103::AsyncEMC2103::new(I2cDevice::new(i2c_bus))
        })
        .await
        .map(cooling::Cooling::new);
        #[cfg(feature = "fan-emc2302")]
        let cooling = i2c_part("EMC2302", || {
            emc230x::Emc230x::new(I2cDevice::new(i2c_bus), board::EMC2302_ADDRESS)
        })
        .await
        .map(|fans| {
            cooling::Cooling::new(
                fans,
                board::TMP1075_ADDRESSES.map(|address| {
                    tmp1075::Tmp1075::with_address(address, I2cDevice::new(i2c_bus))
                }),
            )
        });
        // Without a part (a hardware fault, see `i2c_part`) no power task: the regulator's and the
        // ASIC power's enables keep driving their off level once their drivers go.
        if let (Some(vcore), Some(cooling)) = (vcore, cooling) {
            spawner.spawn(power::power_task(vcore, cooling).unwrap());
        }

        // ASIC chain: UART1 (TX GPIO17, RX GPIO18), NRST on GPIO1 (active low). The receiver
        // wakes its reader at 32 bytes of its 128-byte FIFO, not 120: about 1 ms to empty it at
        // 1 Mbaud before it overflows, which a burst of answers needs.
        let uart_config = uart::Config::default()
            .with_baudrate(115_200)
            .with_rx(uart::RxConfig::default().with_fifo_full_threshold(32));
        let uart = Uart::new(peripherals.UART1, uart_config)
            .unwrap()
            .with_tx(peripherals.GPIO17)
            .with_rx(peripherals.GPIO18)
            .into_async();
        let reset = Output::new(peripherals.GPIO1, Level::Low, OutputConfig::default());
        spawner.spawn(asic::asic_task(asic::AsicUart::new(uart, uart_config), reset).unwrap());
    }

    // WiFi: the station of the settings, and the open setup access point until the station has
    // an address
    let (configured, hostname) = settings::with(|s| (!s.ssid.is_empty(), s.hostname.clone()));
    let station_interface = Interface::station();
    let ap_interface = Interface::access_point();
    let controller = WifiController::new(
        peripherals.WIFI,
        ControllerConfig::default().with_initial_config(Config::AccessPointStation(
            net::station_config(),
            net::ap_config(),
        )),
    )
    .unwrap();

    let mut dhcp = embassy_net::DhcpConfig::default();
    dhcp.hostname = heapless::String::try_from(hostname.as_str()).ok();
    let mut config = embassy_net::Config::dhcpv4(dhcp);
    // an IPv6 link-local address beside the IPv4 one
    config.ipv6 = embassy_net::ConfigV6::Static(embassy_net::StaticConfigV6 {
        address: embassy_net::Ipv6Cidr::new(web::station_ipv6(), 64),
        gateway: None,
        dns_servers: heapless::Vec::new(),
    });

    let rng = Rng::new();
    let seed = (rng.random() as u64) << 32 | rng.random() as u64;

    let (stack, runner) = embassy_net::new(
        station_interface,
        config,
        // web tasks, pool, Bitcoin node (DATUM), primary pool check, DHCP, DNS, mDNS, SNTP, debug
        // report, release download
        mk_static!(StackResources<17>, StackResources::<17>::new()),
        seed,
    );
    let ap_config = embassy_net::Config::ipv4_static(embassy_net::StaticConfigV4 {
        address: embassy_net::Ipv4Cidr::new(net::AP_ADDRESS, net::AP_PREFIX),
        gateway: Some(net::AP_ADDRESS),
        dns_servers: Default::default(),
    });
    let (ap_stack, ap_runner) = embassy_net::new(
        ap_interface,
        ap_config,
        mk_static!(StackResources<6>, StackResources::<6>::new()),
        seed.rotate_left(32),
    );

    spawner.spawn(net::connection_task(controller, configured).unwrap());
    spawner.spawn(net_task(runner).unwrap());
    spawner.spawn(net_task(ap_runner).unwrap());
    spawner.spawn(net::address_task(stack).unwrap());
    spawner.spawn(net::dhcp_task(ap_stack).unwrap());
    spawner.spawn(net::captive_dns_task(ap_stack).unwrap());
    spawner.spawn(net::mdns_task(stack, rng).unwrap());
    spawner.spawn(debug::publish_task(stack).unwrap());
    spawner.spawn(release::download_task(stack).unwrap());

    // web interface, on the station and on the access point
    let app = mk_static!(picoserve::AppRouter<web::App>, web::App.build_app());
    let station_tasks = if system::psram_heap() {
        web::STATION_TASKS
    } else {
        web::STATION_TASKS_WITHOUT_PSRAM
    };
    for id in 0..station_tasks {
        spawner.spawn(web::station_task(id, stack, app).unwrap());
    }
    let setup = mk_static!(
        picoserve::AppRouter<web::SetupApp>,
        web::SetupApp.build_app()
    );
    for id in 0..web::AP_TASKS {
        spawner.spawn(web::ap_task(id, ap_stack, setup).unwrap());
    }

    // Status screens on the OLED, on the shared I2C bus
    #[cfg(feature = "display-oled")]
    spawner.spawn(display::display_task(I2cDevice::new(i2c_bus), stack, button).unwrap());

    // Status screens on the ST7789: 8-bit i80 bus on LCD_CAM (data GPIO39 to GPIO42 and GPIO45 to
    // GPIO48, WR GPIO8, DC GPIO7, CS GPIO6, 4 MHz), RD GPIO9 held high, reset GPIO5 (active low),
    // panel power GPIO15 and backlight GPIO38 (active high).
    #[cfg(feature = "display-st7789")]
    {
        use esp_hal::lcd_cam::{
            lcd::i8080::{self, I8080},
            LcdCam,
        };
        let lcd_cam = LcdCam::new(peripherals.LCD_CAM).into_async();
        let i8080 = I8080::new(
            lcd_cam.lcd,
            peripherals.DMA_CH0,
            i8080::Config::default().with_frequency(Rate::from_mhz(4)),
        )
        .unwrap()
        .with_cs(peripherals.GPIO6)
        .with_dc(peripherals.GPIO7)
        .with_wrx(peripherals.GPIO8)
        .with_data0(peripherals.GPIO39)
        .with_data1(peripherals.GPIO40)
        .with_data2(peripherals.GPIO41)
        .with_data3(peripherals.GPIO42)
        .with_data4(peripherals.GPIO45)
        .with_data5(peripherals.GPIO46)
        .with_data6(peripherals.GPIO47)
        .with_data7(peripherals.GPIO48);
        let lcd = display::Lcd::new(
            i8080,
            esp_hal::dma_tx_buffer!(display::ROW_BYTES).unwrap(),
            Output::new(peripherals.GPIO5, Level::High, OutputConfig::default()),
            Output::new(peripherals.GPIO38, Level::Low, OutputConfig::default()),
            Output::new(peripherals.GPIO9, Level::High, OutputConfig::default()),
            Output::new(peripherals.GPIO15, Level::High, OutputConfig::default()),
        );
        spawner.spawn(display::display_task(lcd, stack, button).unwrap());
    }

    // Without a display, the BOOT button has a task of its own
    #[cfg(not(any(feature = "display-oled", feature = "display-st7789")))]
    spawner.spawn(button::button_task(button).unwrap());

    // The Bitaxe Accessory Port: UART2, TX GPIO39, RX GPIO40 (boards with the original pins)
    #[cfg(not(any(feature = "pins-color", feature = "devkit")))]
    {
        let bap_uart = Uart::new(
            peripherals.UART2,
            uart::Config::default().with_baudrate(115_200),
        )
        .unwrap()
        .with_tx(peripherals.GPIO39)
        .with_rx(peripherals.GPIO40)
        .into_async();
        let (rx, tx) = bap_uart.split();
        spawner.spawn(bap::bap_task(rx, tx).unwrap());
    }

    // The setup service over Bluetooth LE, in setup mode
    #[cfg(feature = "ble")]
    spawner.spawn(ble::ble_task(peripherals.BT).unwrap());

    // The wall clock, from NTP when the settings ask for it
    spawner.spawn(clock::ntp_task(stack).unwrap());

    // Pool session, or the self-test's job
    match self_test {
        Some(mode) => spawner.spawn(selftest::self_test_task(mode).unwrap()),
        None => spawner.spawn(
            pool::pool_task(
                stack,
                mk_static!([u8; 1536], [0; 1536]),
                mk_static!([u8; 1536], [0; 1536]),
                psram,
            )
            .unwrap(),
        ),
    }

    loop {
        Timer::after(Duration::from_secs(60)).await;
    }
}

#[embassy_executor::task(pool_size = 2)]
async fn net_task(mut runner: Runner<'static, Interface>) {
    runner.run().await
}

/// Tries of an I2C part's set-up at boot, and the time between them.
#[cfg(not(feature = "devkit"))]
const I2C_PART_TRIES: u32 = 5;
#[cfg(not(feature = "devkit"))]
const I2C_PART_RETRY: Duration = Duration::from_millis(200);

/// Sets up the I2C part `name` with `setup`, tried again when it fails: a reset that cut one of
/// its transactions can leave a part deaf to its address for a moment. A part that never answers
/// is a hardware fault: reported, and `None`, so the chips are never powered.
#[cfg(not(feature = "devkit"))]
async fn i2c_part<T, E: core::fmt::Debug, F: core::future::Future<Output = Result<T, E>>>(
    name: &str,
    mut setup: impl FnMut() -> F,
) -> Option<T> {
    for attempt in 1..=I2C_PART_TRIES {
        match setup().await {
            Ok(part) => return Some(part),
            Err(e) => {
                wlog!(
                    Warn,
                    "power",
                    "{} did not answer ({}/{}): {:?}",
                    name,
                    attempt,
                    I2C_PART_TRIES,
                    e
                );
                Timer::after(I2C_PART_RETRY).await;
            }
        }
    }
    wlog!(
        Error,
        "power",
        "{} not found: the chips stay unpowered",
        name
    );
    let mut message = heapless::String::<64>::new();
    let _ = core::fmt::Write::write_fmt(&mut message, format_args!("{name} Not Found"));
    status::update(|s| s.hardware_fault = Some(message));
    None
}

/// A miner restarts after a panic rather than staying halted; the next start reports it.
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    system::restart_after_panic(info)
}
