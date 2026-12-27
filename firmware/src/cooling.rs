//! ASIC temperature and fan.
//!
//! - `fan-emc2101`: one ASIC, whose temperature is the EMC2101 internal sensor plus an offset
//!   (`asic-temp-internal`) or the chip's diode on the external channel.
//! - `fan-emc2103`: a chip diode on each external channel, with the ideality and beta of
//!   `board::EMC2103_DIODE` when set, the fan driven by direct setting.
//! - `fan-emc2302`: two fans on an EMC2302 driven together, the ASIC temperature from one or two
//!   TMP1075 board sensors plus an offset.

#[cfg(feature = "fan-emc2101")]
pub use emc2101_fan::Cooling;
#[cfg(feature = "fan-emc2103")]
pub use emc2103_fan::Cooling;
#[cfg(feature = "fan-emc2302")]
pub use emc2302_fan::Cooling;

/// ASIC temperatures (°C).
#[derive(Clone, Copy)]
pub struct Temps {
    /// What the board measures, NaN when absent or unread.
    pub chips: [f32; 2],
    /// The hottest, NaN when a sensor can't be read.
    pub hottest: f32,
}

impl Temps {
    /// No temperature.
    pub const NONE: Temps = Temps {
        chips: [f32::NAN; 2],
        hottest: f32::NAN,
    };
}

/// Whether the ASIC temperature comes from the chips' own diodes, which a BM1366 or later
/// connects once its bring-up sets its analog mux and not while it is off or reset: the reading
/// means nothing until the chips run.
pub fn reads_chip_diodes() -> bool {
    #[cfg(feature = "fan-emc2101")]
    let diodes = !crate::board::asic_temp_internal() && !cfg!(feature = "asic-bm1397");
    #[cfg(feature = "fan-emc2103")]
    let diodes = true;
    #[cfg(feature = "fan-emc2302")]
    let diodes = false;
    diodes
}

#[cfg(feature = "fan-emc2302")]
mod emc2302_fan {
    use defmt::{debug, error, Debug2Format};
    use emc230x::{Emc230x, FanSelect};
    use tmp1075::Tmp1075;

    use super::{hottest, Temps};
    use crate::{board, power::BusDevice};

    /// The fans of the EMC2302.
    const FANS: [u16; 2] = [1, 2];

    /// The board sensors by the chips.
    const SENSORS: usize = board::TMP1075_ADDRESSES.len();

    pub struct Cooling {
        fans: Emc230x<BusDevice>,
        sensors: [Tmp1075<BusDevice>; SENSORS],
    }

    impl Cooling {
        pub fn new(fans: Emc230x<BusDevice>, sensors: [Tmp1075<BusDevice>; SENSORS]) -> Self {
            Self { fans, sensors }
        }

        /// Sets the fan outputs to open drain, where the board wants them so (the driver sets them
        /// push-pull), and the fans to full speed.
        pub async fn init(&mut self) {
            if !board::EMC2302_PUSH_PULL {
                match self.fans.pwm_output_config().await {
                    Ok(mut config) => {
                        for fan in FANS {
                            config.open_drain(fan);
                        }
                        if let Err(e) = self.fans.set_pwm_output_config(config).await {
                            error!("fan PWM setup failed: {}", Debug2Format(&e));
                        }
                    }
                    Err(e) => error!("reading the fan PWM setup failed: {}", Debug2Format(&e)),
                }
            }
            let _ = self.set_fan(100).await;
        }

        /// The board sensors plus [`board::TMP1075_OFFSET_C`].
        pub async fn asic_temp(&mut self) -> Temps {
            let mut chips = [f32::NAN; 2];
            for ((sensor, address), chip) in self
                .sensors
                .iter_mut()
                .zip(board::TMP1075_ADDRESSES)
                .zip(chips.iter_mut())
            {
                match sensor.get_temperature_float().await {
                    Ok(t) => {
                        debug!("TMP1075 {:x}: {} °C", address, t);
                        *chip = t + board::temp_offset_c(board::TMP1075_OFFSET_C);
                    }
                    Err(e) => error!("reading the TMP1075 at {:x} failed: {}", address, e),
                }
            }
            Temps {
                chips,
                hottest: hottest(&chips[..SENSORS]),
            }
        }

        /// Speed of the first fan, `None` when it can't be read.
        pub async fn fan_rpm(&mut self) -> Option<u16> {
            self.fans
                .rpm(FanSelect(FANS[0]))
                .await
                .ok()
                .filter(|&rpm| rpm != u16::MAX)
        }

        /// The second fan's speed.
        pub async fn fan2_rpm(&mut self) -> Option<u16> {
            self.fans
                .rpm(FanSelect(FANS[1]))
                .await
                .ok()
                .filter(|&rpm| rpm != u16::MAX)
        }

        /// False when the controller can't be set.
        pub async fn set_fan(&mut self, percent: u8) -> bool {
            let percent = percent.min(100);
            let mut ok = true;
            for fan in FANS {
                if let Err(e) = self.fans.set_duty_cycle(FanSelect(fan), percent).await {
                    ok = false;
                    error!(
                        "setting fan {} to {}% failed: {}",
                        fan,
                        percent,
                        Debug2Format(&e)
                    );
                }
            }
            ok
        }
    }
}

#[cfg(feature = "fan-emc2101")]
mod emc2101_fan {
    use bounded_integer::BoundedU8;
    use defmt::{error, info};
    use emc2101::{AsyncEMC2101, BetaCompensation};
    use fugit::HertzU32;
    use miner_core::thermal;

    use super::Temps;
    use crate::{board, power::BusDevice};

    const FAN_PWM_FREQ: HertzU32 = HertzU32::Hz(5806);

    pub struct Cooling {
        sensor: AsyncEMC2101<BusDevice>,
    }

    impl Cooling {
        pub fn new(sensor: AsyncEMC2101<BusDevice>) -> Self {
            Self { sensor }
        }

        /// Sets up the fan output at full speed, the TACH input and the temperature channel.
        pub async fn init(&mut self) {
            if let Err(e) = self.sensor.set_fan_pwm(FAN_PWM_FREQ, false).await {
                error!("fan PWM setup failed: {}", e);
            }
            if let Err(e) = self.sensor.enable_tach_input().await {
                error!("enabling the fan TACH input failed: {}", e);
            }
            let _ = self.set_fan(100).await;
            let (ideality, beta) = board::emc2101_diode();
            if ideality.is_some() || beta.is_some() {
                self.configure_diode(ideality, beta).await;
            }
        }

        /// The ASIC temperature.
        pub async fn asic_temp(&mut self) -> Temps {
            let temp = if board::asic_temp_internal() {
                self.sensor.temp_internal().await.map(f32::from)
            } else {
                self.sensor.temp_external_precise().await
            };
            let temp = match temp {
                // a chip's diode reads as faulty until the chip connects it
                Ok(t) if !board::asic_temp_internal() && thermal::emc2101_diode_fault(t) => {
                    f32::NAN
                }
                Ok(t) => t + board::temp_offset_c(board::ASIC_TEMP_OFFSET_C),
                Err(e) => {
                    error!("reading the ASIC temperature failed: {}", e);
                    f32::NAN
                }
            };
            Temps {
                chips: [temp, f32::NAN],
                hottest: temp,
            }
        }

        /// Fan speed, `None` when it can't be read.
        pub async fn fan_rpm(&mut self) -> Option<u16> {
            self.sensor.fan_rpm().await.ok()
        }

        /// One fan only.
        pub async fn fan2_rpm(&mut self) -> Option<u16> {
            None
        }

        /// False when the controller can't be set.
        pub async fn set_fan(&mut self, percent: u8) -> bool {
            let step = BoundedU8::new(thermal::emc2101_fan_step(percent)).unwrap_or(BoundedU8::MAX);
            if let Err(e) = self.sensor.set_fan_power(step).await {
                error!("setting the fan to {}% failed: {}", percent, e);
                return false;
            }
            true
        }

        /// Sets the external diode ideality factor and beta compensation to the chip's diode.
        /// Writes the diode settings given.
        async fn configure_diode(&mut self, ideality: Option<u8>, beta: Option<u8>) {
            if let Some(raw) = ideality {
                match BoundedU8::new(raw) {
                    Some(ideality) => {
                        if let Err(e) = self.sensor.set_ideality_factor(ideality).await {
                            error!("setting the EMC2101 ideality factor failed: {}", e);
                        }
                    }
                    None => error!("invalid EMC2101 ideality factor {:x}", raw),
                }
            }
            if let Some(raw) = beta {
                match BetaCompensation::try_from(raw) {
                    Ok(beta) => {
                        if let Err(e) = self.sensor.set_beta_compensation(beta).await {
                            error!("setting the EMC2101 beta compensation failed: {}", e);
                        }
                    }
                    Err(_) => error!("invalid EMC2101 beta compensation {:x}", raw),
                }
            }
            info!("EMC2101 diode: ideality {}, beta {}", ideality, beta);
        }
    }
}

#[cfg(feature = "fan-emc2103")]
mod emc2103_fan {
    use bounded_integer::BoundedU8;
    use defmt::{debug, error, info};
    use emc2103::{AsyncEMC2103, BetaCompensation, Channel, ExternalDiode, PwmBase};

    use super::{hottest, Temps};
    use crate::{board, power::BusDevice};

    pub struct Cooling {
        sensor: AsyncEMC2103<BusDevice>,
    }

    impl Cooling {
        pub fn new(sensor: AsyncEMC2103<BusDevice>) -> Self {
            Self { sensor }
        }

        /// Sets up the fan output (normal polarity, direct setting; open drain at the default base
        /// frequency, or push-pull at 26 kHz) at full speed and the temperature channels.
        pub async fn init(&mut self) {
            let push_pull = board::EMC2103_PUSH_PULL_26KHZ;
            if let Err(e) = self.sensor.set_pwm_output(push_pull, false).await {
                error!("fan PWM setup failed: {}", e);
            }
            if push_pull {
                if let Err(e) = self
                    .sensor
                    .set_pwm_frequency(PwmBase::Base26kHz, BoundedU8::MIN)
                    .await
                {
                    error!("fan PWM frequency setup failed: {}", e);
                }
            }
            if let Err(e) = self.sensor.disable_lut().await {
                error!("disabling the fan Look-Up Table failed: {}", e);
            }
            if let Err(e) = self.sensor.set_fan_direct().await {
                error!("setting the fan to direct drive failed: {}", e);
            }
            let _ = self.set_fan(100).await;
            let (ideality, beta) = board::emc2103_diode();
            if ideality.is_some() || beta.is_some() {
                self.configure_diodes(ideality, beta).await;
            }
        }

        /// The two chips with a diode.
        pub async fn asic_temp(&mut self) -> Temps {
            let first = self.chip_temp(Channel::External1).await;
            let second = self.chip_temp(Channel::External2).await;
            debug!(
                "ASIC diodes: External1 {} °C, External2 {} °C",
                first, second
            );
            let chips = [first, second];
            Temps {
                chips,
                hottest: hottest(&chips),
            }
        }

        /// Fan speed, `None` when it can't be read.
        pub async fn fan_rpm(&mut self) -> Option<u16> {
            self.sensor.fan_rpm().await.ok()
        }

        /// One fan only.
        pub async fn fan2_rpm(&mut self) -> Option<u16> {
            None
        }

        /// False when the controller can't be set.
        pub async fn set_fan(&mut self, percent: u8) -> bool {
            let percent = BoundedU8::new(percent).unwrap_or(BoundedU8::MAX);
            if let Err(e) = self.sensor.set_fan_percent(percent).await {
                error!("setting the fan to {}% failed: {}", percent.get(), e);
                return false;
            }
            true
        }

        /// Sets the ideality factor and beta compensation of both external channels to the chips'
        /// diodes.
        /// Writes the diode settings given, on both external channels.
        async fn configure_diodes(&mut self, ideality: Option<u8>, beta: Option<BetaCompensation>) {
            let ideality = match ideality.map(|raw| (raw, BoundedU8::new(raw))) {
                Some((raw, None)) => {
                    error!("invalid EMC2103 ideality factor {:x}", raw);
                    None
                }
                Some((_, valid)) => valid,
                None => None,
            };
            for diode in [ExternalDiode::External1, ExternalDiode::External2] {
                if let Some(ideality) = ideality {
                    if let Err(e) = self.sensor.set_ideality_factor(diode, ideality).await {
                        error!(
                            "setting the EMC2103 {} ideality factor failed: {}",
                            diode, e
                        );
                    }
                }
                if let Some(beta) = beta {
                    if let Err(e) = self.sensor.set_beta_compensation(diode, beta).await {
                        error!(
                            "setting the EMC2103 {} beta compensation failed: {}",
                            diode, e
                        );
                    }
                }
            }
            info!(
                "EMC2103 diodes: ideality {}, beta {}",
                ideality.map(|i| i.get()),
                beta
            );
        }

        /// Temperature of the chip on `channel` (°C), NaN when it can't be read.
        async fn chip_temp(&mut self, channel: Channel) -> f32 {
            match self.sensor.temperature(channel).await {
                Ok(t) => t + board::temp_offset_c(0.0),
                Err(e) => {
                    error!("reading the ASIC temperature on {} failed: {}", channel, e);
                    f32::NAN
                }
            }
        }
    }
}

/// The hottest of the temperatures, NaN when one is NaN.
#[cfg(any(feature = "fan-emc2103", feature = "fan-emc2302"))]
fn hottest(chips: &[f32]) -> f32 {
    if chips.iter().any(|t| t.is_nan()) {
        f32::NAN
    } else {
        chips.iter().copied().fold(f32::NAN, f32::max)
    }
}
