//! Which status screen to show.

/// A status screen, in carousel order from [`Screen::Connection`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    SelfTest,
    FirmwareUpdate,
    AsicStatus,
    Overheat,
    Connection,
    BitaxeLogo,
    OsmuLogo,
    Urls,
    Stats,
    Mining,
    Wifi,
}

impl Screen {
    /// Whether this screen shows a condition, and stays while it lasts.
    fn is_alert(self) -> bool {
        matches!(
            self,
            Screen::SelfTest | Screen::FirmwareUpdate | Screen::AsicStatus | Screen::Overheat
        )
    }

    /// Time on the screen before the next one (ms).
    fn delay_ms(self) -> u32 {
        match self {
            Screen::SelfTest | Screen::FirmwareUpdate | Screen::AsicStatus | Screen::Overheat => 0,
            Screen::Connection => 1_000,
            Screen::BitaxeLogo | Screen::OsmuLogo => 3_000,
            Screen::Urls | Screen::Stats | Screen::Mining | Screen::Wifi => 10_000,
        }
    }

    /// The screen after this one: the carousel loops from [`Screen::Urls`] to [`Screen::Wifi`].
    fn next(self) -> Screen {
        match self {
            Screen::SelfTest
            | Screen::FirmwareUpdate
            | Screen::AsicStatus
            | Screen::Overheat
            | Screen::Connection => Screen::BitaxeLogo,
            Screen::BitaxeLogo => Screen::OsmuLogo,
            Screen::OsmuLogo => Screen::Urls,
            Screen::Urls => Screen::Stats,
            Screen::Stats => Screen::Mining,
            Screen::Mining => Screen::Wifi,
            Screen::Wifi => Screen::Urls,
        }
    }
}

/// The conditions a screen shows while they last, by priority.
#[derive(Clone, Copy, Debug, Default)]
pub struct Alerts {
    /// The self-test runs, or has finished.
    pub self_test: bool,
    /// A firmware update is being written.
    pub firmware_update: bool,
    /// The chain fails to come up.
    pub asic_error: bool,
    /// The chips are off after an overheat.
    pub overheat: bool,
    /// A block was found and not yet dismissed: the statistics screen stays.
    pub new_block: bool,
}

/// The screen shown, from the miner state, the time and the button.
///
/// The self-test screen while it runs, the firmware update screen while an update is written,
/// the ASIC status screen while the chain fails to come up, then the overheat screen while the
/// chips are off after an overheat. Without network, the connection screen. With it, the
/// connection screen a second more, then the Bitaxe and OSMU logos, then the URLs, statistics,
/// mining and Wi-Fi screens in a loop, each for its delay or until the button. A large display
/// shows the statistics screen alone once connected. A block found holds the statistics screen.
pub struct Carousel {
    screen: Screen,
    /// Time on the current screen while connected (ms).
    elapsed_ms: u32,
    large: bool,
}

impl Carousel {
    pub fn new(large: bool) -> Self {
        Self {
            screen: Screen::Connection,
            elapsed_ms: 0,
            large,
        }
    }

    /// The screen to show `dt_ms` after the last update.
    pub fn update(&mut self, dt_ms: u32, connected: bool, alerts: Alerts) -> Screen {
        if alerts.self_test {
            self.show(Screen::SelfTest);
        } else if alerts.firmware_update {
            self.show(Screen::FirmwareUpdate);
        } else if alerts.asic_error {
            self.show(Screen::AsicStatus);
        } else if alerts.overheat {
            self.show(Screen::Overheat);
        } else if !connected || self.screen.is_alert() {
            self.show(Screen::Connection);
        } else if self.large || alerts.new_block {
            self.show(Screen::Stats);
        } else {
            self.elapsed_ms = self.elapsed_ms.saturating_add(dt_ms);
            if self.elapsed_ms > self.screen.delay_ms() {
                self.show(self.screen.next());
            }
        }
        self.screen
    }

    /// The button: the next screen of the carousel, or the statistics on a large display.
    pub fn button(&mut self) -> Screen {
        match self.screen {
            screen if screen.is_alert() => {}
            _ if self.large => self.show(Screen::Stats),
            screen => self.show(screen.next()),
        }
        self.screen
    }

    /// Time on the current screen while connected (ms).
    pub fn elapsed_ms(&self) -> u32 {
        self.elapsed_ms
    }

    fn show(&mut self, screen: Screen) {
        if self.screen != screen {
            self.screen = screen;
            self.elapsed_ms = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Alerts = Alerts {
        self_test: false,
        firmware_update: false,
        asic_error: false,
        overheat: false,
        new_block: false,
    };
    const OVERHEAT: Alerts = Alerts {
        overheat: true,
        ..NONE
    };
    const ASIC_ERROR: Alerts = Alerts {
        asic_error: true,
        ..NONE
    };

    #[test]
    fn connection_until_the_network_is_up() {
        let mut carousel = Carousel::new(false);
        assert_eq!(carousel.update(60_000, false, NONE), Screen::Connection);
        // a second more once connected
        assert_eq!(carousel.update(1_000, true, NONE), Screen::Connection);
        assert_eq!(carousel.update(500, true, NONE), Screen::BitaxeLogo);
    }

    #[test]
    fn logos_then_a_loop() {
        let mut carousel = Carousel::new(false);
        carousel.update(1_500, true, NONE);
        let mut seen = [Screen::Connection; 8];
        for screen in seen.iter_mut() {
            // 500 ms steps, as the display refreshes
            loop {
                let shown = carousel.update(500, true, NONE);
                if carousel.elapsed_ms() == 0 {
                    *screen = shown;
                    break;
                }
            }
        }
        assert_eq!(
            seen,
            [
                Screen::OsmuLogo,
                Screen::Urls,
                Screen::Stats,
                Screen::Mining,
                Screen::Wifi,
                Screen::Urls,
                Screen::Stats,
                Screen::Mining,
            ]
        );
    }

    #[test]
    fn the_button_moves_on() {
        let mut carousel = Carousel::new(false);
        carousel.update(0, true, NONE);
        assert_eq!(carousel.button(), Screen::BitaxeLogo);
        assert_eq!(carousel.button(), Screen::OsmuLogo);
        assert_eq!(carousel.button(), Screen::Urls);
        assert_eq!(carousel.update(500, true, NONE), Screen::Urls);
    }

    #[test]
    fn large_displays_show_the_statistics() {
        let mut carousel = Carousel::new(true);
        assert_eq!(carousel.update(500, false, NONE), Screen::Connection);
        assert_eq!(carousel.update(500, true, NONE), Screen::Stats);
        assert_eq!(carousel.update(60_000, true, NONE), Screen::Stats);
        assert_eq!(carousel.button(), Screen::Stats);
    }

    #[test]
    fn overheat_shows_while_set() {
        let mut carousel = Carousel::new(false);
        carousel.update(500, true, NONE);
        assert_eq!(carousel.update(500, true, OVERHEAT), Screen::Overheat);
        assert_eq!(carousel.button(), Screen::Overheat);
        assert_eq!(carousel.update(500, true, OVERHEAT), Screen::Overheat);
        // cooled down: back through the connection screen
        assert_eq!(carousel.update(500, true, NONE), Screen::Connection);
        assert_eq!(carousel.update(1500, true, NONE), Screen::BitaxeLogo);
    }

    #[test]
    fn alerts_by_priority() {
        let mut carousel = Carousel::new(false);
        let all = Alerts {
            self_test: true,
            firmware_update: true,
            asic_error: true,
            overheat: true,
            new_block: true,
        };
        assert_eq!(carousel.update(500, true, all), Screen::SelfTest);
        assert_eq!(carousel.button(), Screen::SelfTest);
        let all = Alerts {
            self_test: false,
            ..all
        };
        assert_eq!(carousel.update(500, true, all), Screen::FirmwareUpdate);
        assert_eq!(carousel.button(), Screen::FirmwareUpdate);
        assert_eq!(carousel.update(500, true, NONE), Screen::Connection);
    }

    #[test]
    fn a_block_found_holds_the_statistics() {
        let mut carousel = Carousel::new(false);
        let block = Alerts {
            new_block: true,
            ..NONE
        };
        carousel.update(1_000, true, NONE);
        assert_eq!(carousel.update(500, true, NONE), Screen::BitaxeLogo);
        assert_eq!(carousel.update(500, true, block), Screen::Stats);
        assert_eq!(carousel.update(60_000, true, block), Screen::Stats);
        // dismissed: the carousel goes on
        assert_eq!(carousel.update(10_001, true, NONE), Screen::Mining);
    }

    #[test]
    fn asic_status_shows_first() {
        let mut carousel = Carousel::new(true);
        assert_eq!(
            carousel.update(
                500,
                false,
                Alerts {
                    overheat: true,
                    ..ASIC_ERROR
                }
            ),
            Screen::AsicStatus
        );
        assert_eq!(carousel.button(), Screen::AsicStatus);
        assert_eq!(carousel.update(500, true, ASIC_ERROR), Screen::AsicStatus);
        // the chain is up: back through the connection screen
        assert_eq!(carousel.update(500, true, NONE), Screen::Connection);
        assert_eq!(carousel.update(500, true, NONE), Screen::Stats);
    }
}
