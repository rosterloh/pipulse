//! Display dimming: full brightness until no button has been pressed for
//! `PIPULSE_DIM_TIMEOUT` seconds, then `PIPULSE_DIM_LEVEL` percent until the
//! next press. A timeout of 0 (the default) keeps the display at full
//! brightness.

use std::time::{Duration, Instant};

/// Full brightness, in percent.
pub const MAX: u8 = 100;

const DEFAULT_LEVEL: u8 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// `None` means never dim.
    pub timeout: Option<Duration>,
    /// Dimmed brightness in percent (0–100).
    pub level: u8,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            timeout: None,
            level: DEFAULT_LEVEL,
        }
    }
}

impl Config {
    /// Reads `PIPULSE_DIM_TIMEOUT` and `PIPULSE_DIM_LEVEL`. An invalid value
    /// is reported on stderr and replaced by its default.
    pub fn from_env() -> Self {
        let timeout = std::env::var("PIPULSE_DIM_TIMEOUT").ok();
        let level = std::env::var("PIPULSE_DIM_LEVEL").ok();
        let (config, errors) = Self::parse(timeout.as_deref(), level.as_deref());
        for e in errors {
            eprintln!("pipulse: {e}, using the default");
        }
        config
    }

    fn parse(timeout: Option<&str>, level: Option<&str>) -> (Self, Vec<String>) {
        let mut config = Self::default();
        let mut errors = Vec::new();
        if let Some(s) = timeout {
            match s.trim().parse::<u64>() {
                Ok(0) => {}
                Ok(secs) => config.timeout = Some(Duration::from_secs(secs)),
                Err(_) => errors.push(format!(
                    "PIPULSE_DIM_TIMEOUT={s:?} is not a whole number of seconds"
                )),
            }
        }
        if let Some(s) = level {
            match s.trim().parse::<u8>() {
                Ok(l) if l <= MAX => config.level = l,
                _ => errors.push(format!(
                    "PIPULSE_DIM_LEVEL={s:?} is not a percentage (0-100)"
                )),
            }
        }
        (config, errors)
    }
}

/// Tracks button activity and decides the display brightness.
pub struct Dimmer {
    config: Config,
    last_press: Instant,
    dimmed: bool,
}

impl Dimmer {
    /// Starts at full brightness, with the timeout counting from `now`.
    pub fn new(config: Config, now: Instant) -> Self {
        Self {
            config,
            last_press: now,
            dimmed: false,
        }
    }

    /// Records a button press. Returns `true` if the display was dimmed, in
    /// which case the press should only wake it and not change page.
    pub fn press(&mut self, now: Instant) -> bool {
        self.last_press = now;
        self.dimmed
    }

    /// Returns the new brightness in percent if it changed since the last call.
    pub fn update(&mut self, now: Instant) -> Option<u8> {
        let dim = self
            .config
            .timeout
            .is_some_and(|t| now.saturating_duration_since(self.last_press) >= t);
        if dim == self.dimmed {
            return None;
        }
        self.dimmed = dim;
        Some(if dim { self.config.level } else { MAX })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECS: fn(u64) -> Duration = Duration::from_secs;

    fn dimmer(timeout: u64, level: u8) -> (Dimmer, Instant) {
        let t0 = Instant::now();
        let config = Config {
            timeout: (timeout > 0).then(|| SECS(timeout)),
            level,
        };
        (Dimmer::new(config, t0), t0)
    }

    #[test]
    fn dims_after_timeout_and_only_reports_changes() {
        let (mut d, t0) = dimmer(30, 10);
        assert_eq!(d.update(t0), None);
        assert_eq!(d.update(t0 + SECS(29)), None);
        assert_eq!(d.update(t0 + SECS(30)), Some(10));
        assert_eq!(d.update(t0 + SECS(31)), None);
    }

    #[test]
    fn press_while_dimmed_only_wakes() {
        let (mut d, t0) = dimmer(30, 10);
        assert_eq!(d.update(t0 + SECS(30)), Some(10));
        assert!(d.press(t0 + SECS(40)));
        assert_eq!(d.update(t0 + SECS(40)), Some(MAX));
        // Awake again: the next press acts normally.
        assert!(!d.press(t0 + SECS(41)));
        assert_eq!(d.update(t0 + SECS(41)), None);
    }

    #[test]
    fn press_restarts_timeout() {
        let (mut d, t0) = dimmer(30, 10);
        assert!(!d.press(t0 + SECS(20)));
        assert_eq!(d.update(t0 + SECS(49)), None);
        assert_eq!(d.update(t0 + SECS(50)), Some(10));
    }

    #[test]
    fn zero_timeout_never_dims() {
        let (mut d, t0) = dimmer(0, 10);
        assert_eq!(d.update(t0 + SECS(1_000_000)), None);
        assert!(!d.press(t0 + SECS(1_000_001)));
    }

    #[test]
    fn parses_config() {
        assert_eq!(Config::parse(None, None), (Config::default(), vec![]));
        assert_eq!(
            Config::parse(Some("300"), Some("0")).0,
            Config {
                timeout: Some(SECS(300)),
                level: 0
            }
        );
        assert_eq!(Config::parse(Some("0"), None).0.timeout, None);
    }

    #[test]
    fn invalid_config_falls_back_to_defaults() {
        let (config, errors) = Config::parse(Some("5m"), Some("101"));
        assert_eq!(config, Config::default());
        assert_eq!(errors.len(), 2);
        assert_eq!(Config::parse(None, Some("-1")).1.len(), 1);
    }
}
