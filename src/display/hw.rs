use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use linux_embedded_hal::{
    CdevPin, Delay, SpidevDevice,
    gpio_cdev::{self, Chip, LineHandle, LineRequestFlags},
    spidev::{SpiModeFlags, SpidevOptions},
};
use mipidsi::{
    Builder, NoResetPin, interface::SpiInterface, models::ST7789, options::ColorInversion,
};

use crate::AppError;

const SPI_DC: u32 = 25;
const BACKLIGHT: u32 = 22;
/// Software PWM period for the backlight (200 Hz). GPIO 22 has no hardware PWM.
const PWM_PERIOD: Duration = Duration::from_millis(5);
pub const W: u16 = 240;
pub const H: u16 = 240;

type Display = mipidsi::Display<SpiInterface<'static, SpidevDevice, CdevPin>, ST7789, NoResetPin>;

pub struct HwDisplay {
    pub display: Display,
    pub backlight: Backlight,
}

/// Backlight brightness, driven by a thread that owns the GPIO line. At 0 or
/// 100 % the line is held low or high and the thread parks; in between it
/// toggles the line every `PWM_PERIOD`.
pub struct Backlight {
    level: Arc<AtomicU8>,
    thread: JoinHandle<()>,
}

impl Backlight {
    fn new(line: LineHandle) -> Self {
        let level = Arc::new(AtomicU8::new(crate::dimmer::MAX));
        let shared = Arc::clone(&level);
        let thread = thread::spawn(move || {
            if let Err(e) = pwm(&line, &shared) {
                eprintln!("pipulse: backlight line {BACKLIGHT}: {e}");
            }
        });
        Self { level, thread }
    }

    /// Sets the brightness in percent (0–100).
    pub fn set(&self, percent: u8) -> Result<(), AppError> {
        if self.thread.is_finished() {
            return Err(AppError::Gpio(format!(
                "backlight line {BACKLIGHT}: PWM thread stopped"
            )));
        }
        self.level
            .store(percent.min(crate::dimmer::MAX), Ordering::Relaxed);
        self.thread.thread().unpark();
        Ok(())
    }
}

fn pwm(line: &LineHandle, level: &AtomicU8) -> Result<(), gpio_cdev::Error> {
    let max = u32::from(crate::dimmer::MAX);
    loop {
        match u32::from(level.load(Ordering::Relaxed)) {
            0 => {
                line.set_value(0)?;
                thread::park();
            }
            l if l >= max => {
                line.set_value(1)?;
                thread::park();
            }
            l => {
                let on = PWM_PERIOD * l / max;
                line.set_value(1)?;
                thread::sleep(on);
                line.set_value(0)?;
                thread::sleep(PWM_PERIOD - on);
            }
        }
    }
}

pub fn init() -> Result<HwDisplay, AppError> {
    let mut chip =
        Chip::new("/dev/gpiochip0").map_err(|e| AppError::Gpio(format!("/dev/gpiochip0: {e}")))?;

    let dc = CdevPin::new(
        chip.get_line(SPI_DC)
            .and_then(|l| l.request(LineRequestFlags::OUTPUT, 0, "pipulse-dc"))
            .map_err(|e| AppError::Gpio(format!("DC line {SPI_DC}: {e}")))?,
    )
    .map_err(|e| AppError::Gpio(format!("DC line {SPI_DC}: {e}")))?;

    let backlight = chip
        .get_line(BACKLIGHT)
        .and_then(|l| l.request(LineRequestFlags::OUTPUT, 1, "pipulse-bl"))
        .map_err(|e| AppError::Gpio(format!("backlight line {BACKLIGHT}: {e}")))?;

    let mut spi = SpidevDevice::open("/dev/spidev0.0")
        .map_err(|e| AppError::Spi(format!("/dev/spidev0.0: {e}")))?;
    spi.configure(
        &SpidevOptions::new()
            .bits_per_word(8)
            .max_speed_hz(60_000_000)
            .mode(SpiModeFlags::SPI_MODE_0)
            .build(),
    )
    .map_err(|e| AppError::Spi(format!("configure: {e}")))?;

    let buffer: &'static mut [u8; 512] = Box::leak(Box::new([0u8; 512]));
    let di = SpiInterface::new(spi, dc, buffer);
    let mut delay = Delay;

    let display = Builder::new(ST7789, di)
        .display_size(W, H)
        .invert_colors(ColorInversion::Inverted)
        .init(&mut delay)
        .map_err(|e| AppError::Display(format!("ST7789 init: {e:?}")))?;

    Ok(HwDisplay {
        display,
        backlight: Backlight::new(backlight),
    })
}
