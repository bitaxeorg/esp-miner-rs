//! Status screens on the I2C OLED (SSD1306 128 × 32, SSD1309 128 × 64, or SH1107 64 × 128 or
//! 128 × 128), in the 6 × 8 font, turned by the rotation setting.

use alloc::boxed::Box;
use defmt::{info, warn, Debug2Format};
use embassy_net::Stack;
use embassy_time::{Duration, Instant, Timer};
use embedded_hal_async::i2c::I2c;
use esp_hal::gpio::Input;
use miner_core::{
    carousel::Screen,
    ui::{column_top, draw_qr, Align, Label},
};
use ssd1306::{
    mode::BufferedGraphicsModeAsync,
    prelude::*,
    size::{DisplaySize128x32, DisplaySize128x64},
    I2CDisplayInterface, Ssd1306Async,
};

use super::{
    fonts::PORTFOLIO_6X8,
    images, run,
    sh1107::{self, Sh1107},
    Panel, View,
};
use crate::power::BusDevice;

/// I2C addresses an OLED can answer at.
const ADDRESS: u8 = 0x3C;
const ALTERNATE_ADDRESS: u8 = 0x3D;
/// Display off: control byte (command), then the command.
const DISPLAY_OFF: [u8; 2] = [0x00, 0xAE];
/// Space between the logo screen texts and the right edge.
const LOGO_TEXT_MARGIN: i32 = 8;
/// Side of the QR code beside the connection screen, and the gap before it.
const QR_SIZE: i32 = 32;
const QR_GAP: i32 = 2;

/// The lines a column screen is made for: a taller display gets a pixel more between them.
const EXPECTED_LINES: i32 = 4;

type Display<S> = Ssd1306Async<I2CInterface<BusDevice>, S, BufferedGraphicsModeAsync<S>>;

/// The panel's controller and size, on the heap: the task's future is static.
enum Driver {
    Short(Box<Display<DisplaySize128x32>>),
    Tall(Box<Display<DisplaySize128x64>>),
    Sh1107(Box<Sh1107>),
}

/// The panel, its size as turned.
struct Oled {
    driver: Driver,
    width: i32,
    height: i32,
}

impl Driver {
    fn plot(&mut self, x: i32, y: i32) {
        match self {
            Driver::Short(d) => d.set_pixel(x as u32, y as u32, true),
            Driver::Tall(d) => d.set_pixel(x as u32, y as u32, true),
            Driver::Sh1107(d) => d.set_pixel(x, y),
        }
    }

    fn clear(&mut self) {
        match self {
            Driver::Short(d) => d.clear_buffer(),
            Driver::Tall(d) => d.clear_buffer(),
            Driver::Sh1107(d) => d.clear(),
        }
    }

    async fn flush(&mut self) {
        let failed = match self {
            Driver::Short(d) => d.flush().await.is_err(),
            Driver::Tall(d) => d.flush().await.is_err(),
            Driver::Sh1107(d) => d.flush().await.is_err(),
        };
        if failed {
            warn!("OLED display update failed");
        }
    }

    async fn set_on(&mut self, on: bool) {
        let failed = match self {
            Driver::Short(d) => d.set_display_on(on).await.is_err(),
            Driver::Tall(d) => d.set_display_on(on).await.is_err(),
            Driver::Sh1107(d) => d.set_on(on).await.is_err(),
        };
        if failed {
            warn!("OLED display power failed");
        }
    }
}

/// A screen change slides the new screen in from the right over this long, in this many frames.
const SLIDE: Duration = Duration::from_millis(528);
const SLIDE_FRAMES: i32 = 16;

impl Oled {
    /// Draws `view` into the frame buffer, moved `dx` pixels right; what falls outside is cut.
    fn render(&mut self, view: &View<'_>, dx: i32) {
        let (width, height) = (self.width, self.height);
        let driver = &mut self.driver;
        let mut plot = |x: i32, y: i32| {
            let x = x + dx;
            if (0..width).contains(&x) && (0..height).contains(&y) {
                driver.plot(x, y);
            }
        };
        let font = &PORTFOLIO_6X8;
        let line_height = i32::from(font.line_height);
        if view.identify {
            let image = &images::IDENTIFY;
            image.draw(
                (width - image.width) / 2,
                (height - image.height) / 2,
                &mut plot,
            );
            return;
        }
        match view.screen {
            Screen::BitaxeLogo => {
                let logo = &images::BITAXE_LOGO;
                logo.draw(
                    (width - logo.width) / 2,
                    (height - logo.height) / 2 + 1,
                    &mut plot,
                );
                // name and board number right aligned, above the vertical middle
                for (text, dy) in [(env!("BOARD_NAME"), -12), (env!("BOARD_VERSION"), -4)] {
                    let x = width - LOGO_TEXT_MARGIN - font.text_width(text);
                    font.draw(text, x, (height - line_height) / 2 + dy, &mut plot);
                }
            }
            Screen::OsmuLogo => {
                let logo = &images::OSMU_LOGO;
                logo.draw(
                    (width - logo.width) / 2,
                    (height - logo.height) / 2,
                    &mut plot,
                );
            }
            _ => {
                let mut text_width = width;
                if let Some(qr) = view.qr() {
                    if draw_qr(&qr, width - QR_SIZE, 0, QR_SIZE, &mut plot) {
                        text_width -= QR_SIZE + QR_GAP;
                    }
                }
                let lines = view.lines();
                let pad = i32::from(height / line_height > EXPECTED_LINES);
                let top = column_top(lines.len(), line_height, pad, 0, height);
                for (i, (text, scroll)) in lines.iter().enumerate() {
                    Label {
                        font,
                        text,
                        x: 0,
                        y: top + i as i32 * (line_height + pad),
                        width: text_width,
                        height: line_height,
                        align: Align::Left,
                        scroll_ms: scroll.then_some(view.screen_ms),
                    }
                    .draw(&mut plot);
                }
            }
        }
        let x = width - font.text_width(view.notification);
        font.draw(view.notification, x, 0, &mut plot);
    }

    fn clear(&mut self) {
        self.driver.clear();
    }

    async fn flush(&mut self) {
        self.driver.flush().await;
    }
}

impl Panel for Oled {
    const LARGE: bool = false;

    async fn draw(&mut self, view: &View<'_>) {
        self.clear();
        self.render(view, 0);
        self.flush().await;
    }

    async fn slide(&mut self, from: &View<'_>, to: &View<'_>) {
        let start = Instant::now();
        for frame in 1..SLIDE_FRAMES {
            let x = self.width * frame / SLIDE_FRAMES;
            self.clear();
            self.render(from, -x);
            self.render(to, self.width - x);
            self.flush().await;
            Timer::at(start + SLIDE * frame as u32 / SLIDE_FRAMES as u32).await;
        }
        self.draw(to).await;
    }

    async fn set_on(&mut self, on: bool) {
        self.driver.set_on(on).await;
    }
}

/// Finds the OLED, then shows the status screens on it. Ends at once when no OLED answers.
#[embassy_executor::task]
pub async fn display_task(mut bus: BusDevice, stack: Stack<'static>, button: Input<'static>) {
    let address = if bus.write(ADDRESS, &DISPLAY_OFF).await.is_ok() {
        ADDRESS
    } else if bus.write(ALTERNATE_ADDRESS, &DISPLAY_OFF).await.is_ok() {
        ALTERNATE_ADDRESS
    } else {
        info!("no OLED display found");
        return;
    };
    let (rotation, invert, display, offset) = crate::settings::with(|s| {
        let offset = if s.display_offset_set {
            s.display_offset as u8
        } else {
            sh1107::DEFAULT_OFFSET
        };
        (s.rotation, s.invert_screen, s.display.clone(), offset)
    });
    let sh1107_size = match display.as_str() {
        "SH1107 (64x128)" => Some((64, 128)),
        "SH1107 (128x128)" => Some((128, 128)),
        _ => None,
    };
    let mut oled = if let Some((w, h)) = sh1107_size {
        let mut panel = Box::new(Sh1107::new(bus, address, w, h, rotation));
        let (width, height) = panel.dimensions();
        if panel.init(invert, offset).await.is_err() {
            warn!("OLED display setup failed");
            return;
        }
        Oled {
            driver: Driver::Sh1107(panel),
            width,
            height,
        }
    } else {
        let interface = if address == ADDRESS {
            I2CDisplayInterface::new(bus)
        } else {
            I2CDisplayInterface::new_alternate_address(bus)
        };
        // The panel is mounted upside down for the driver: its Rotate180 (no segment remap,
        // normal COM scan) is the upright image. 90° turns the image a quarter turn
        // counter-clockwise, the text then running up the panel.
        let rotation = match rotation {
            90 => DisplayRotation::Rotate90,
            180 => DisplayRotation::Rotate0,
            270 => DisplayRotation::Rotate270,
            _ => DisplayRotation::Rotate180,
        };
        macro_rules! ssd1306 {
            ($variant:ident, $size:expr) => {{
                let mut d = Box::new(
                    Ssd1306Async::new(interface, $size, rotation).into_buffered_graphics_mode(),
                );
                let (w, h) = d.dimensions();
                let setup = match d.init().await {
                    Ok(()) if invert => d.set_invert(true).await,
                    other => other,
                };
                if let Err(e) = setup {
                    warn!("OLED display setup failed: {}", Debug2Format(&e));
                    return;
                }
                Oled {
                    driver: Driver::$variant(d),
                    width: i32::from(w),
                    height: i32::from(h),
                }
            }};
        }
        if display.starts_with("SSD1309") {
            ssd1306!(Tall, DisplaySize128x64)
        } else {
            ssd1306!(Short, DisplaySize128x32)
        }
    };
    info!("OLED display found: {} x {}", oled.width, oled.height);
    run(&mut oled, stack, button).await;
}
