//! The SH1107 OLED controller (64 × 128 or 128 × 128 panels) on I2C: a frame buffer of pages, a
//! byte being 8 rows of a column, sent page by page; the rotation applied in the buffer.

use embedded_hal_async::i2c::I2c;

use crate::power::BusDevice;

/// The controller's RAM: 16 pages of 8 rows by 128 columns.
const COLUMNS: usize = 128;
const PAGES: usize = 16;
/// Control bytes: a stream of commands, a stream of display data.
const COMMANDS: u8 = 0x00;
const DATA: u8 = 0x40;
/// The display offset when none is set.
pub const DEFAULT_OFFSET: u8 = 0x60;
const CONTRAST: u8 = 0x80;
/// Display off, start line 0, contrast, page addressing, no segment remap, normal scan, 128
/// commons, clock, pre-charge, VCOM level, a byte the controller takes as a column address,
/// display from the RAM, normal colours.
const SETUP: [u8; 21] = [
    0xAE, 0xDC, 0x00, 0x81, 0x2F, 0x20, 0x00, 0xA0, 0xC7, 0xA8, 0x7F, 0xD5, 0x51, 0xD9, 0x22, 0xDB,
    0x35, 0xDA, 0x12, 0xA4, 0xA6,
];
const DISPLAY_ON: u8 = 0xAF;
const DISPLAY_OFF: u8 = 0xAE;
const NORMAL: u8 = 0xA6;
const REVERSE: u8 = 0xA7;

type Error = <BusDevice as embedded_hal_async::i2c::ErrorType>::Error;

pub struct Sh1107 {
    bus: BusDevice,
    address: u8,
    /// The panel, and the rotation drawn with (degrees).
    width: usize,
    height: usize,
    rotation: u16,
    buffer: [u8; COLUMNS * PAGES],
}

impl Sh1107 {
    pub fn new(bus: BusDevice, address: u8, width: usize, height: usize, rotation: u16) -> Self {
        Self {
            bus,
            address,
            width: width.min(COLUMNS),
            height: height.min(PAGES * 8),
            rotation,
            buffer: [0; COLUMNS * PAGES],
        }
    }

    /// The drawing's size, as turned.
    pub fn dimensions(&self) -> (i32, i32) {
        let (w, h) = (self.width as i32, self.height as i32);
        if self.rotation == 90 || self.rotation == 270 {
            (h, w)
        } else {
            (w, h)
        }
    }

    async fn commands(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let mut out = [0u8; 1 + SETUP.len()];
        out[0] = COMMANDS;
        out[1..=bytes.len()].copy_from_slice(bytes);
        self.bus.write(self.address, &out[..=bytes.len()]).await
    }

    /// Sets the controller up and turns the display on. Without `invert` the image shows
    /// reversed, a lit background; with it lit pixels on black.
    pub async fn init(&mut self, invert: bool, offset: u8) -> Result<(), Error> {
        self.commands(&SETUP).await?;
        self.commands(&[0x81, CONTRAST]).await?;
        self.commands(&[0xD3, offset]).await?;
        self.commands(&[if invert { NORMAL } else { REVERSE }])
            .await?;
        self.commands(&[DISPLAY_ON]).await
    }

    pub fn clear(&mut self) {
        self.buffer.fill(0);
    }

    /// Lights the pixel at `(x, y)` of the turned drawing. 90° turns it a quarter turn
    /// counter-clockwise.
    pub fn set_pixel(&mut self, x: i32, y: i32) {
        let (w, h) = (self.width as i32, self.height as i32);
        let (px, py) = match self.rotation {
            90 => (y, h - 1 - x),
            180 => (w - 1 - x, h - 1 - y),
            270 => (w - 1 - y, x),
            _ => (x, y),
        };
        if (0..w).contains(&px) && (0..h).contains(&py) {
            let (px, py) = (px as usize, py as usize);
            self.buffer[py / 8 * self.width + px] |= 1 << (py % 8);
        }
    }

    /// Sends the frame buffer, a page at a time from column 0.
    pub async fn flush(&mut self) -> Result<(), Error> {
        let mut data = [0u8; 1 + COLUMNS];
        data[0] = DATA;
        for page in 0..self.height / 8 {
            self.commands(&[0x10, 0x00, 0xB0 | page as u8]).await?;
            let from = page * self.width;
            data[1..=self.width].copy_from_slice(&self.buffer[from..from + self.width]);
            self.bus.write(self.address, &data[..=self.width]).await?;
        }
        Ok(())
    }

    pub async fn set_on(&mut self, on: bool) -> Result<(), Error> {
        self.commands(&[if on { DISPLAY_ON } else { DISPLAY_OFF }])
            .await
    }
}
