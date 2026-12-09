//! The BOOT button (GPIO0, active low). The display task reads it on a board with a display;
//! without one, its own task does: a short press opens updates, a long one toggles the setup
//! access point.

use embassy_time::Duration;

/// Presses of the button closer than this count once.
pub const DEBOUNCE: Duration = Duration::from_millis(50);
/// How long a press that toggles the setup access point lasts.
pub const LONG_PRESS: Duration = Duration::from_secs(2);

#[cfg(not(any(feature = "display-oled", feature = "display-st7789")))]
#[embassy_executor::task]
pub async fn button_task(mut button: esp_hal::gpio::Input<'static>) {
    use embassy_time::{with_timeout, Timer};
    loop {
        button.wait_for_falling_edge().await;
        Timer::after(DEBOUNCE).await;
        if button.is_low() {
            match with_timeout(LONG_PRESS - DEBOUNCE, button.wait_for_high()).await {
                Ok(()) => crate::ota::unlock_from_button(),
                Err(_) => {
                    crate::net::TOGGLE_AP.signal(());
                    button.wait_for_high().await;
                }
            }
        }
    }
}
