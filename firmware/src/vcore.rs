//! Core voltage regulator.
//!
//! - `vcore-dac` (Max, Ultra up to 205, Supra 400/401): a TPS40305 buck whose output a DS4432
//!   current DAC moves through its feedback node, enabled by PWR_EN (active low), with an INA260
//!   on the 5 V input.
//! - `vcore-tps546` (Ultra 207, Supra 402 and later, Gamma, GammaTurbo): a TPS546D24A buck, or a
//!   stack of them, driven over PMBus, which also measures its input, output and temperature.
//! - `vcore-tps53647` (NerdQAxe+, NerdQAxe++): a TPS53647 multi-phase buck, set over PMBus and
//!   enabled by PWR_EN (active high), which also measures its input, output and power stages'
//!   temperature; the chips' other supplies are LDOs with an enable of their own.

#[cfg(feature = "vcore-dac")]
pub use dac::Vcore;
#[cfg(feature = "vcore-tps546")]
pub use pmbus::{PhaseCount, Tps546Config, Vcore};
#[cfg(feature = "vcore-tps53647")]
pub use vid::{PhaseCount, Tps53647Config, Vcore};

/// What the board measures of its power, each `None` when it can't be read.
#[derive(Clone, Copy, Default)]
pub struct Reading {
    pub power_w: Option<f32>,
    pub vin_v: Option<f32>,
    /// Core voltage of a chip.
    pub vcore_v: Option<f32>,
    pub current_a: Option<f32>,
    /// Regulator temperature (°C), on the boards that measure it.
    pub vr_temp_c: Option<f32>,
    /// A fault the regulator reports.
    pub fault: Option<&'static str>,
    /// Why the output went off by itself, on a regulator that then starts again on its own: the
    /// chips have lost their settings, and their power is to be cut.
    pub cut: Option<&'static str>,
}

/// The fault a PMBus regulator's status word reports, the most serious first.
#[cfg(any(feature = "vcore-tps546", feature = "vcore-tps53647"))]
fn status_fault(status: pmbus_adapter::StatusWord) -> Option<&'static str> {
    use pmbus_adapter::StatusWord;
    let faults = [
        (
            StatusWord::VOUT_OV_FAULT,
            "An output overvoltage fault has occurred",
        ),
        (
            StatusWord::IOUT_OC_FAULT,
            "An output overcurrent fault has occurred",
        ),
        (
            StatusWord::VIN_UV_FAULT,
            "An input undervoltage fault has occurred",
        ),
        (
            StatusWord::TEMPERATURE,
            "A temperature fault/warning has occurred",
        ),
        (StatusWord::OFF, "The voltage regulator is turned off"),
    ];
    let fault = faults
        .iter()
        .find(|(flag, _)| status.contains(*flag))
        .map(|(_, message)| *message);
    if let Some(message) = fault {
        defmt::warn!("regulator status {:#06x}: {}", status.bits(), message);
    }
    fault
}

#[cfg(feature = "vcore-dac")]
mod dac {
    use defmt::{error, info, warn};
    use ds4432::{AsyncDS4432, Status};
    use esp_hal::{
        analog::adc::{Adc, AdcCalCurve, AdcPin},
        gpio::{Input, Output},
        peripherals::{ADC1, GPIO2},
        Async,
    };
    use ina260::AsyncINA260;
    use miner_core::vcore;

    use super::Reading;
    use crate::{board, power::BusDevice};

    /// The ADC input wired to the core supply, calibrated.
    pub type VcorePin = AdcPin<GPIO2<'static>, ADC1<'static>, AdcCalCurve<ADC1<'static>>>;
    /// The ADC and its core supply input, none on a chip without ADC calibration.
    pub type VcoreAdc = Option<(Adc<'static, ADC1<'static>, Async>, VcorePin)>;

    pub struct Vcore {
        dac: AsyncDS4432<BusDevice>,
        monitor: AsyncINA260<BusDevice>,
        /// PWR_EN, active low.
        enable: Output<'static>,
        /// The DC jack's sense, high with a plug in.
        plug: Input<'static>,
        adc: VcoreAdc,
    }

    impl Vcore {
        pub fn new(
            dac: AsyncDS4432<BusDevice>,
            monitor: AsyncINA260<BusDevice>,
            enable: Output<'static>,
            plug: Input<'static>,
            adc: VcoreAdc,
        ) -> Self {
            Self {
                dac,
                monitor,
                enable,
                plug,
                adc,
            }
        }

        /// Sets the DAC for `volts`, then enables the regulator: set before, it starts at the target
        /// voltage instead of its nominal ~1.5 V. False when the core power stays off.
        pub async fn on(&mut self, volts: f32) -> bool {
            if !board::asic_power_allowed(|| self.plug.is_high()) {
                error!("the ASIC power enable is off: no DC plug sensed");
                return false;
            }
            if !self.set_voltage(volts).await {
                return false;
            }
            self.enable.set_low();
            true
        }

        /// Moves the output to `volts`, on or off. False when the DAC can't be set.
        pub async fn set_voltage(&mut self, volts: f32) -> bool {
            let current_ua =
                vcore::feedback_current_ua(volts, board::VCORE_RA_OHM, board::VCORE_RB_OHM);
            let status = if current_ua >= 0.0 {
                Status::SourceMicroAmp(current_ua)
            } else {
                Status::SinkMicroAmp(-current_ua)
            };
            if let Err(e) = self.dac.set_status(ds4432::Output::Zero, status).await {
                error!("setting the core voltage failed: {}", e);
                return false;
            }
            info!("core voltage set to {} V", volts);
            true
        }

        pub async fn off(&mut self) {
            self.enable.set_high();
        }

        /// Whether the DAC answers: its output 0 register reads.
        pub async fn test(&mut self) -> bool {
            match self.dac.status(ds4432::Output::Zero).await {
                Ok(status) => {
                    info!("DS4432 output 0: {}", defmt::Debug2Format(&status));
                    true
                }
                Err(e) => {
                    error!("reading the DS4432 failed: {}", e);
                    false
                }
            }
        }

        /// Whether each phase carries at least `min_a`: a single phase here.
        pub async fn phases_carry(&mut self, _phases: u8, _min_a: f32) -> bool {
            true
        }

        /// Logs the input power and the core voltage with the ASIC temperature, and returns them:
        /// the input power, voltage and current, and the core voltage on the ADC (calibrated mV).
        pub async fn log(&mut self, asic_temp: f32) -> Reading {
            let vcore_mv = match &mut self.adc {
                Some((adc, pin)) => adc.read_oneshot(pin).await.ok(),
                None => None,
            };
            let vcore_v = vcore_mv
                .filter(|&mv| mv > 0)
                .map(|mv| f32::from(mv) / 1000.0);
            match (
                self.monitor.power().await,
                self.monitor.current().await,
                self.monitor.voltage().await,
            ) {
                (Ok(mw), Ok(ua), Ok(uv)) => {
                    info!(
                        "ASIC {} °C, input {} mW ({} mV, {} mA), core {} mV",
                        asic_temp,
                        mw,
                        uv / 1000,
                        ua / 1000,
                        vcore_mv
                    );
                    Reading {
                        power_w: Some(mw as f32 / 1000.0),
                        vin_v: Some(uv as f32 / 1_000_000.0),
                        vcore_v,
                        current_a: Some(ua as f32 / 1_000_000.0),
                        vr_temp_c: None,
                        fault: None,
                        cut: None,
                    }
                }
                _ => {
                    warn!(
                        "ASIC {} °C, reading the INA260 failed, core {} mV",
                        asic_temp, vcore_mv
                    );
                    Reading {
                        vcore_v,
                        ..Reading::default()
                    }
                }
            }
        }
    }
}

#[cfg(feature = "vcore-tps546")]
mod pmbus {
    use defmt::{error, info, warn};
    use embassy_time::{Duration, Timer};
    use esp_hal::gpio::Output;
    use pmbus_adapter::PmbusAdaptor;
    use smbus_adapter::SmbusAdaptor;
    pub use tps546::PhaseCount;
    use tps546::{
        CompensationConfig, OnOffConfig, Operation, PinDetectOverride, StackConfig, SyncConfig,
        Tps546,
    };

    use super::{status_fault, Reading};
    use crate::{board, power::BusDevice};

    /// PMBus address of the TPS546.
    const ADDRESS: u8 = 0x24;
    /// IC_DEVICE_ID of the TPS546D24A and of the TPS546D24S.
    const DEVICE_IDS: [[u8; 6]; 2] = [
        [0x54, 0x49, 0x54, 0x6D, 0x24, 0x41],
        [0x54, 0x49, 0x54, 0x6D, 0x24, 0x62],
    ];
    /// Time for the TPS546 to answer after power up, then between IC_DEVICE_ID attempts.
    const ID_FIRST_DELAY: Duration = Duration::from_millis(15);
    const ID_RETRY_DELAY: Duration = Duration::from_millis(3);
    const ID_ATTEMPTS: usize = 6;
    /// Time for the ASIC power enable to settle before the regulator is used.
    const ENABLE_SETTLE: Duration = Duration::from_millis(20);

    /// Output limits and margins, relative to VOUT_COMMAND (the TPS546 default format).
    const VOUT_OV_FAULT: f32 = 1.25;
    const VOUT_OV_WARN: f32 = 1.16;
    const VOUT_MARGIN_HIGH: f32 = 1.1;
    const VOUT_MARGIN_LOW: f32 = 0.9;
    const VOUT_UV_WARN: f32 = 0.9;
    const VOUT_UV_FAULT: f32 = 0.75;
    /// Fault responses: input overvoltage, output overcurrent (shut down, no retry), over
    /// temperature (wait for cooling, then retry) and TON_MAX.
    const VIN_OV_FAULT_RESPONSE: u8 = 0xB7;
    const IOUT_OC_FAULT_RESPONSE: u8 = 0xC0;
    const OT_FAULT_RESPONSE: u8 = 0xFF;
    const TON_MAX_FAULT_RESPONSE: u8 = 0x3B;
    const OT_WARN_C: f32 = 105.0;
    const OT_FAULT_C: f32 = 145.0;
    /// Turn-on rise time (ms). The turn-on and turn-off delays, the turn-off fall time and
    /// TON_MAX_FAULT_LIMIT are 0.
    const TON_RISE_MS: f32 = 3.0;

    /// Board-specific TPS546 settings (V, A).
    #[derive(Clone, Copy)]
    pub struct Tps546Config {
        /// PHASE: 0x00 for a single TPS546, 0xFF for every phase of a stack.
        pub phase: u8,
        /// Phases of the stack.
        pub stack: PhaseCount,
        /// SYNC_CONFIG raw value.
        pub sync: u8,
        /// COMPENSATION_CONFIG, `None` to keep the pin-detected one.
        pub compensation: Option<[u8; 5]>,
        pub vin_on: f32,
        pub vin_off: f32,
        pub vin_uv_warn: Option<f32>,
        pub vin_ov_fault: f32,
        pub vout_scale_loop: f32,
        pub vout_min: f32,
        pub vout_max: f32,
        pub iout_oc_warn: f32,
        pub iout_oc_fault: f32,
    }

    pub struct Vcore {
        tps: Tps546<BusDevice>,
        /// ASIC power enable, active high, on the boards that have one.
        enable: Option<Output<'static>>,
    }

    impl Vcore {
        pub fn new(bus: BusDevice, enable: Option<Output<'static>>) -> Self {
            Self {
                tps: Tps546::new(PmbusAdaptor::new(SmbusAdaptor::new(bus)), ADDRESS),
                enable,
            }
        }

        /// Moves the output to `volts` for each of the [`board::VOLTAGE_DOMAINS`] in series, the
        /// regulator on. False when out of range or not written.
        pub async fn set_voltage(&mut self, volts: f32) -> bool {
            let (config, _) = board::tps546();
            let vout = volts * board::VOLTAGE_DOMAINS as f32;
            if !(config.vout_min..=config.vout_max).contains(&vout) {
                error!(
                    "regulator output {} V outside of {} V to {} V",
                    vout, config.vout_min, config.vout_max
                );
                return false;
            }
            match self.tps.set_vout_command(vout).await {
                Ok(()) => {
                    info!(
                        "core voltage set to {} V (regulator output {} V)",
                        volts, vout
                    );
                    true
                }
                Err(e) => {
                    error!("setting the TPS546 output failed: {}", e);
                    false
                }
            }
        }

        /// Enables the ASIC power, configures the regulator with the output off, then sets the
        /// output to `volts` for each of the [`board::VOLTAGE_DOMAINS`] in series and turns it on.
        /// False when the core power stays off.
        pub async fn on(&mut self, volts: f32) -> bool {
            let (config, frequency) = board::tps546();
            let vout = volts * board::VOLTAGE_DOMAINS as f32;
            if !(config.vout_min..=config.vout_max).contains(&vout) {
                error!(
                    "regulator output {} V outside of {} V to {} V",
                    vout, config.vout_min, config.vout_max
                );
                return false;
            }
            if let Some(enable) = &mut self.enable {
                if !board::asic_power_allowed(|| false) {
                    error!("the ASIC power enable is off in the board's settings");
                    return false;
                }
                enable.set_high();
                Timer::after(ENABLE_SETTLE).await;
            }
            if !self.identify().await {
                error!("no TPS546 found");
                return false;
            }
            if let Err(e) = self.configure(&config, frequency, vout).await {
                error!("configuring the TPS546 failed: {}", e);
                return false;
            }
            if let Err(e) = self.tps.set_operation(Operation::from_raw(0x80)).await {
                error!("turning the TPS546 output on failed: {}", e);
                return false;
            }
            match self.tps.get_operation().await {
                Ok(op) if op.on => {}
                Ok(op) => warn!("TPS546 OPERATION reads {:x} after turning on", op.to_raw()),
                Err(e) => warn!("reading the TPS546 OPERATION failed: {}", e),
            }
            info!(
                "core voltage set to {} V (regulator output {} V)",
                volts, vout
            );
            true
        }

        pub async fn off(&mut self) {
            if let Some(enable) = &mut self.enable {
                enable.set_low();
            }
            if let Err(e) = self.tps.set_operation(Operation::from_raw(0x00)).await {
                error!("turning the TPS546 output off failed: {}", e);
            }
        }

        /// Whether the regulator answers: no DAC on this board.
        pub async fn test(&mut self) -> bool {
            true
        }

        /// Whether each of the `phases` phases carries at least `min_a`, read one phase at a
        /// time (PHASE then READ_IOUT); the PHASE setting is restored after.
        pub async fn phases_carry(&mut self, phases: u8, min_a: f32) -> bool {
            let Ok(original) = self.tps.get_phase().await else {
                error!("reading PHASE failed");
                return false;
            };
            let mut ok = true;
            for phase in 0..phases {
                let current = match self.tps.set_phase(phase).await {
                    Ok(()) => self.tps.read_iout().await.ok(),
                    Err(_) => None,
                };
                match current {
                    Some(a) if a >= min_a => info!("phase {}: {} A", phase, a),
                    Some(a) => {
                        error!("phase {} carries {} A, less than {} A", phase, a, min_a);
                        ok = false;
                        break;
                    }
                    None => {
                        error!("reading the current of phase {} failed", phase);
                        ok = false;
                        break;
                    }
                }
            }
            if self.tps.set_phase(original).await.is_err() {
                error!("restoring PHASE {:#04x} failed", original);
                ok = false;
            }
            ok
        }

        /// The fault the regulator reports.
        async fn fault(&mut self) -> Option<&'static str> {
            status_fault(self.tps.get_status_word().await.ok()?)
        }

        /// Logs the regulator readings with the ASIC temperature, and returns them: the output
        /// power plus [`board::POWER_OFFSET_W`] for the rest of the board, the input voltage, the
        /// output voltage of each voltage domain and the output current.
        pub async fn log(&mut self, asic_temp: f32) -> Reading {
            match (
                self.tps.read_vin().await,
                self.tps.read_vout().await,
                self.tps.read_iout().await,
                self.tps.read_temperature().await,
            ) {
                (Ok(vin), Ok(vout), Ok(iout), Ok(temp)) => {
                    info!(
                        "ASIC {} °C, core {} mW ({} mV, {} mA), input {} mV, regulator {} °C",
                        asic_temp,
                        (vout * iout * 1000.0) as u32,
                        (vout * 1000.0) as u32,
                        (iout * 1000.0) as u32,
                        (vin * 1000.0) as u32,
                        temp
                    );
                    Reading {
                        power_w: Some(vout * iout + board::POWER_OFFSET_W),
                        vin_v: Some(vin),
                        vcore_v: Some(vout / board::VOLTAGE_DOMAINS as f32),
                        current_a: Some(iout),
                        vr_temp_c: Some(temp),
                        fault: self.fault().await,
                        cut: None,
                    }
                }
                _ => {
                    warn!("ASIC {} °C, reading the TPS546 failed", asic_temp);
                    Reading::default()
                }
            }
        }

        /// Whether IC_DEVICE_ID is a TPS546D24A or TPS546D24S.
        async fn identify(&mut self) -> bool {
            Timer::after(ID_FIRST_DELAY).await;
            for _ in 0..ID_ATTEMPTS {
                if let Ok(id) = self.tps.get_ic_device_id().await {
                    // The block starts with its byte count.
                    if DEVICE_IDS
                        .iter()
                        .any(|known| id.get(1..) == Some(&known[..]))
                    {
                        return true;
                    }
                }
                Timer::after(ID_RETRY_DELAY).await;
            }
            false
        }

        /// Writes every setting with the output at `volts`, the output staying off. Nothing is
        /// stored in the NVM.
        async fn configure(
            &mut self,
            config: &Tps546Config,
            frequency_khz: f32,
            volts: f32,
        ) -> Result<(), <BusDevice as embedded_hal_async::i2c::ErrorType>::Error> {
            info!(
                "TPS546: phase {:x}, {} kHz, VIN on {} V off {} V, VOUT {} V to {} V, IOUT warn {} A fault {} A",
                config.phase,
                frequency_khz,
                config.vin_on,
                config.vin_off,
                config.vout_min,
                config.vout_max,
                config.iout_oc_warn,
                config.iout_oc_fault
            );
            let tps = &mut self.tps;
            tps.set_operation(Operation::from_raw(0x00)).await?;
            // power conversion follows OPERATION and the CONTROL pin until configured
            tps.set_on_off_config(OnOffConfig::from_raw(0x1F)).await?;
            tps.init().await?;
            // power conversion follows OPERATION only
            tps.set_on_off_config(OnOffConfig::from_raw(0x1B)).await?;
            tps.set_stack_config(StackConfig {
                phase_count: config.stack,
            })
            .await?;
            tps.set_sync_config(SyncConfig::from_raw(config.sync))
                .await?;
            tps.set_phase(config.phase).await?;
            tps.set_frequency_switch(frequency_khz).await?;
            if let Some(compensation) = config.compensation {
                tps.set_compensation_config(CompensationConfig::from_bytes(compensation))
                    .await?;
            }

            if let Some(limit) = config.vin_uv_warn {
                tps.set_vin_uv_warn_limit(limit).await?;
            }
            tps.set_vin_on(config.vin_on).await?;
            tps.set_vin_off(config.vin_off).await?;
            tps.set_vin_ov_fault_limit(config.vin_ov_fault).await?;
            tps.set_vin_ov_fault_response(VIN_OV_FAULT_RESPONSE).await?;

            tps.set_vout_scale_loop(config.vout_scale_loop).await?;
            tps.set_vout_command(volts).await?;
            tps.set_vout_max(config.vout_max).await?;
            tps.set_vout_min(config.vout_min).await?;
            tps.set_vout_ov_fault_limit(VOUT_OV_FAULT).await?;
            tps.set_vout_ov_warn_limit(VOUT_OV_WARN).await?;
            tps.set_vout_margin_high(VOUT_MARGIN_HIGH).await?;
            tps.set_vout_margin_low(VOUT_MARGIN_LOW).await?;
            tps.set_vout_uv_warn_limit(VOUT_UV_WARN).await?;
            tps.set_vout_uv_fault_limit(VOUT_UV_FAULT).await?;

            tps.set_iout_oc_warn_limit(config.iout_oc_warn).await?;
            tps.set_iout_oc_fault_limit(config.iout_oc_fault).await?;
            tps.set_iout_oc_fault_response(IOUT_OC_FAULT_RESPONSE)
                .await?;

            tps.set_ot_warn_limit(OT_WARN_C).await?;
            tps.set_ot_fault_limit(OT_FAULT_C).await?;
            tps.set_ot_fault_response(OT_FAULT_RESPONSE).await?;

            tps.set_ton_delay(0.0).await?;
            tps.set_ton_rise(TON_RISE_MS).await?;
            tps.set_ton_max_fault_limit(0.0).await?;
            tps.set_ton_max_fault_response(TON_MAX_FAULT_RESPONSE)
                .await?;
            tps.set_toff_delay(0.0).await?;
            tps.set_toff_fall(0.0).await?;

            // power up with the pin-detected settings, not the NVM ones
            tps.set_pin_detect_override(PinDetectOverride::from_raw(0xFFFF))
                .await?;
            tps.clear_faults().await
        }
    }
}

#[cfg(feature = "vcore-tps53647")]
mod vid {
    use defmt::{error, info, warn, Debug2Format};
    use embassy_time::{Duration, Instant, Timer};
    use esp_hal::gpio::Output;
    use pmbus_adapter::{PmbusAdaptor, StatusWord};
    use smbus_adapter::SmbusAdaptor;
    pub use tps53647::PhaseCount;
    use tps53647::{
        FrequencyTrise, Interleave, OnOffConfig, OnOffControl, SlewMode, SlewRate, SoftStartRate,
        StatusMfrSpecific, SwitchingFrequency, Tps53647, VidTable,
    };

    use super::{status_fault, Reading};
    use crate::{board, power::BusDevice, status, wlog};

    /// PMBus address of the TPS53647.
    const ADDRESS: u8 = 0x71;
    /// PMBus address of the TPS546 of the NerdQAxe++ revision 7, whose chips are two domains in
    /// series: another board, which this one's core voltage would not suit.
    const OTHER_REGULATOR: u8 = 0x24;

    /// Time with every supply of the chips off before they are powered, then for their LDOs to
    /// settle before the core supply.
    const OFF_TIME: Duration = Duration::from_millis(250);
    const LDO_SETTLE: Duration = Duration::from_millis(100);
    /// Time between the core supply's cut and the LDOs', for the output to discharge.
    const DISCHARGE: Duration = Duration::from_millis(500);
    /// The longest waits for the output to regulate once enabled, then to reach its voltage, and
    /// the time between two looks at it.
    const POWER_GOOD_TIMEOUT: Duration = Duration::from_millis(100);
    const VOUT_TIMEOUT: Duration = Duration::from_secs(2);
    const POLL: Duration = Duration::from_millis(5);

    /// The voltage the output starts at (mV): the regulator takes another once it is on.
    const VBOOT_MV: u16 = 1000;
    const FREQUENCY_KHZ: u16 = 500;
    const VIN_OV_FAULT_V: f32 = 14.0;
    const OT_WARN_C: f32 = 95.0;
    const OT_FAULT_C: f32 = 125.0;

    type Error = tps53647::Error<<BusDevice as embedded_hal_async::i2c::ErrorType>::Error>;

    /// Board-specific TPS53647 settings.
    #[derive(Clone, Copy)]
    pub struct Tps53647Config {
        /// Phases with a power stage.
        pub phases: PhaseCount,
        /// The current (A) the board's IMON resistor is chosen for, the scale of the readings.
        pub imax: u8,
        /// Output overcurrent warning and fault (A).
        pub iout_oc: f32,
        pub vout_min_mv: u16,
        pub vout_max_mv: u16,
    }

    pub struct Vcore {
        tps: Tps53647<BusDevice>,
        /// PWR_EN, the regulator's enable, active high.
        enable: Output<'static>,
        /// LDO_EN, the enable of the chips' LDOs and oscillator, active high.
        ldo_enable: Output<'static>,
        /// A hardware fault of the regulator is reported, until the next start that finds it.
        faulty: bool,
    }

    impl Vcore {
        pub fn new(bus: BusDevice, enable: Output<'static>, ldo_enable: Output<'static>) -> Self {
            Self {
                tps: Tps53647::new(PmbusAdaptor::new(SmbusAdaptor::new(bus)), ADDRESS),
                enable,
                ldo_enable,
                faulty: false,
            }
        }

        /// Powers the chips' LDOs, configures the regulator with the output off, then turns it on
        /// and moves it to `volts`. False when the core power stays off.
        pub async fn on(&mut self, volts: f32) -> bool {
            let Some(mv) = output_mv(volts) else {
                return false;
            };
            if !board::asic_power_allowed(|| false) {
                wlog!(
                    Error,
                    "power",
                    "the ASIC power enable is off in the board's settings"
                );
                return false;
            }
            self.enable.set_low();
            self.ldo_enable.set_low();
            Timer::after(OFF_TIME).await;
            if let Err(e) = self.tps.check_device_code().await {
                error!("no TPS53647: {}", Debug2Format(&e));
                self.report_missing().await;
                return false;
            }
            if core::mem::take(&mut self.faulty) {
                status::update(|s| s.hardware_fault = None);
            }
            self.ldo_enable.set_high();
            Timer::after(LDO_SETTLE).await;
            let result = match self.configure().await {
                Ok(()) => {
                    self.enable.set_high();
                    self.start(mv).await
                }
                Err(e) => Err(e),
            };
            match result {
                Ok(true) => {
                    info!("core voltage set to {} mV", mv);
                    true
                }
                Ok(false) => {
                    let vin = self.tps.read_vin().await.unwrap_or(f32::NAN);
                    let vout = self.tps.read_vout().await.unwrap_or(0);
                    wlog!(
                        Error,
                        "power",
                        "the core supply stays at {} mV for {} mV, input {:.1} V",
                        vout,
                        mv,
                        vin
                    );
                    self.off().await;
                    false
                }
                Err(e) => {
                    wlog!(Error, "power", "setting the TPS53647 failed: {:?}", e);
                    self.off().await;
                    false
                }
            }
        }

        /// Moves the output to `volts`, the regulator on. False when out of range or not written.
        pub async fn set_voltage(&mut self, volts: f32) -> bool {
            let Some(mv) = output_mv(volts) else {
                return false;
            };
            match self.tps.set_vout(mv).await {
                Ok(mv) => {
                    info!("core voltage set to {} mV", mv);
                    true
                }
                Err(e) => {
                    error!("setting the TPS53647 output failed: {}", Debug2Format(&e));
                    false
                }
            }
        }

        /// Cuts the core supply, then the LDOs once it is discharged.
        pub async fn off(&mut self) {
            self.enable.set_low();
            Timer::after(DISCHARGE).await;
            self.ldo_enable.set_low();
        }

        /// Whether the regulator answers: no DAC on this board.
        pub async fn test(&mut self) -> bool {
            true
        }

        /// Whether the `phases` phases carry at least `min_a` each: the regulator measures their
        /// sum, and reports a phase without pulses.
        pub async fn phases_carry(&mut self, phases: u8, min_a: f32) -> bool {
            match (
                self.tps.read_iout().await,
                self.tps.get_status_mfr_specific().await,
            ) {
                (Ok(a), Ok(status)) => {
                    info!("{} phases: {} A", phases, a);
                    let missing = status.contains(StatusMfrSpecific::PHFLT);
                    if missing {
                        error!("a phase of the TPS53647 gives no pulse");
                    }
                    !missing && a >= min_a * f32::from(phases)
                }
                _ => {
                    error!("reading the phases of the TPS53647 failed");
                    false
                }
            }
        }

        /// Logs the regulator readings with the ASIC temperature, and returns them: its input
        /// power and voltage, its output voltage and current, and its hottest power stage.
        pub async fn log(&mut self, asic_temp: f32) -> Reading {
            match (
                self.tps.read_vin().await,
                self.tps.read_pin().await,
                self.tps.read_vout().await,
                self.tps.read_iout().await,
                self.tps.read_temperature().await,
            ) {
                (Ok(vin), Ok(pin), Ok(vout_mv), Ok(iout), Ok(temp)) => {
                    info!(
                        "ASIC {} °C, core {} mV, {} mA, input {} mW, {} mV, regulator {} °C",
                        asic_temp,
                        vout_mv,
                        (iout * 1000.0) as i32,
                        (pin * 1000.0) as i32,
                        (vin * 1000.0) as i32,
                        temp
                    );
                    let status = self.tps.get_status_word().await.ok();
                    let cut = self.cut(status).await;
                    self.faulty |= cut.is_some();
                    Reading {
                        power_w: Some(pin),
                        vin_v: Some(vin),
                        vcore_v: Some(f32::from(vout_mv) / 1000.0),
                        current_a: Some(iout),
                        vr_temp_c: Some(temp),
                        fault: status.and_then(status_fault),
                        cut,
                    }
                }
                _ => {
                    warn!("ASIC {} °C, reading the TPS53647 failed", asic_temp);
                    Reading::default()
                }
            }
        }

        /// Why the output went off since the start, `None` while it is on without a break or off
        /// by intent. After a fault the regulator starts again by itself 22 ms later, the fault
        /// still in its status; after a loss of its 12 V it has its own settings back, VOUT_MAX's
        /// highest code among them.
        async fn cut(&mut self, status: Option<StatusWord>) -> Option<&'static str> {
            if !self.enable.is_set_high() {
                return None;
            }
            let status = status?;
            if status.contains(StatusWord::IOUT_OC_FAULT) {
                return Some("Core Supply Overcurrent");
            }
            if status.contains(StatusWord::VOUT_OV_FAULT) {
                return Some("Core Supply Overvoltage");
            }
            let vout_max = self.tps.get_vout_max().await.ok()?;
            if vout_max != board::TPS53647.vout_max_mv {
                return Some("Core Supply Restarted (12 V input?)");
            }
            status
                .intersects(StatusWord::OFF | StatusWord::VOUT)
                .then_some("Core Supply Fault")
        }

        /// Reports a board without its TPS53647 as a hardware fault: a revision with another
        /// regulator, or a board whose 12 V, which the regulator lives on, is not plugged in.
        async fn report_missing(&mut self) {
            let other = self
                .tps
                .inner()
                .get_vout_mode(OTHER_REGULATOR)
                .await
                .is_ok();
            let fault = if other {
                "Board Revision Not Supported (TPS546)"
            } else {
                "TPS53647 Not Found (12 V input?)"
            };
            wlog!(Error, "power", "{}: the chips stay unpowered", fault);
            let mut message = heapless::String::<64>::new();
            let _ = message.push_str(fault);
            status::update(|s| s.hardware_fault = Some(message));
            self.faulty = true;
        }

        /// Writes every setting, the output off. Nothing is stored in the NVM.
        async fn configure(&mut self) -> Result<(), Error> {
            let config = board::TPS53647;
            let tps = &mut self.tps;
            tps.clear_faults().await?;
            tps.restore_default_all().await?;
            // the output follows the enable pin alone
            tps.set_on_off_config(OnOffConfig::from(OnOffControl::Pin))
                .await?;
            tps.set_frequency_trise(FrequencyTrise {
                frequency: SwitchingFrequency::from_khz(FREQUENCY_KHZ)
                    .ok_or(Error::InvalidValue)?,
                trise: SoftStartRate::Full,
            })
            .await?;
            tps.set_imax(config.imax).await?;
            tps.set_slew_mode(SlewMode {
                vid_table: VidTable::Vr12_0,
                interleave: Interleave::Individual,
                dynamic_phase_shedding: false,
                zero_load_line: true,
                slew_rate: SlewRate::Mvus0_68,
            })
            .await?;
            tps.set_phase_count(config.phases).await?;
            tps.set_vboot(VBOOT_MV).await?;
            tps.set_vout_max(config.vout_max_mv).await?;
            tps.set_vin_ov_fault_limit(VIN_OV_FAULT_V).await?;
            tps.set_ot_warn_limit(OT_WARN_C).await?;
            tps.set_ot_fault_limit(OT_FAULT_C).await?;
            tps.set_iout_oc_warn_limit(config.iout_oc).await?;
            tps.set_iout_oc_fault_limit(config.iout_oc).await?;
            info!(
                "TPS53647: {} phases, IMAX {} A, overcurrent {} A, output up to {} mV",
                board::VCORE_PHASES,
                config.imax,
                config.iout_oc,
                config.vout_max_mv
            );
            Ok(())
        }

        /// Waits for the output, just enabled, to regulate, then moves it to `mv`, which it takes
        /// only once on. False when it does not get there in time.
        async fn start(&mut self, mv: u16) -> Result<bool, Error> {
            let deadline = Instant::now() + POWER_GOOD_TIMEOUT;
            while !self.tps.is_power_good().await? {
                if Instant::now() >= deadline {
                    return Ok(false);
                }
                Timer::after(POLL).await;
            }
            let set = self.tps.set_vout(mv).await?;
            let deadline = Instant::now() + VOUT_TIMEOUT;
            loop {
                Timer::after(POLL).await;
                // within 5 %
                let vout = self.tps.read_vout().await?;
                if u32::from(vout.abs_diff(set)) * 20 <= u32::from(set) {
                    break;
                }
                if Instant::now() >= deadline {
                    return Ok(false);
                }
            }
            // what the start itself set
            self.tps.clear_faults().await?;
            Ok(true)
        }
    }

    /// `volts` in millivolts, `None` out of the board's range.
    fn output_mv(volts: f32) -> Option<u16> {
        let config = board::TPS53647;
        let mv = (volts * 1000.0 + 0.5) as u16;
        if (config.vout_min_mv..=config.vout_max_mv).contains(&mv) {
            return Some(mv);
        }
        error!(
            "core voltage {} mV outside of {} mV to {} mV",
            mv, config.vout_min_mv, config.vout_max_mv
        );
        None
    }
}
