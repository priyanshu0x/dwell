//! Session-local adjustments to automatic opening. The saved idle setting
//! and the threshold used by widgets to detect absence stay independent.
use std::time::Duration;

const QUICK: Duration = Duration::from_secs(3);
const HOUR: Duration = Duration::from_secs(3600);
const CAP: u64 = 30 * 60;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Normal,
    Extended(u64),
    Selected(u64),
    Snoozed,
}

#[derive(Debug)]
pub struct Delay {
    normal: u64,
    mode: Mode,
    until: Duration,
    automatic: Option<Duration>,
}

impl Default for Delay {
    fn default() -> Self {
        Self {
            normal: 0,
            mode: Mode::Normal,
            until: Duration::ZERO,
            automatic: None,
        }
    }
}

impl Delay {
    pub fn sync(&mut self, normal: u64, now: Duration) {
        if self.normal != normal {
            self.normal = normal;
            self.automatic = None;
            self.mode = Mode::Normal;
        }
        if now >= self.until {
            self.mode = Mode::Normal;
        }
    }

    pub fn threshold(&self) -> Option<u64> {
        match self.mode {
            Mode::Normal => Some(self.normal),
            Mode::Extended(seconds) | Mode::Selected(seconds) => Some(seconds),
            Mode::Snoozed => None,
        }
    }

    // A manually requested show is never evidence of an interruption.
    pub fn shown(&mut self, automatic: bool, now: Duration) {
        self.automatic = automatic.then_some(now);
    }

    // Exclude cold window creation and scene rendering from the three seconds.
    pub fn presented(&mut self, now: Duration) {
        if self.automatic.is_some() {
            self.automatic = Some(now);
        }
    }

    pub fn dismissed(&mut self, now: Duration) {
        let Some(shown) = self.automatic.take() else {
            return;
        };
        if matches!(self.mode, Mode::Selected(_) | Mode::Snoozed) {
            return;
        }
        if now.saturating_sub(shown) > QUICK {
            self.mode = Mode::Normal;
        } else if self.normal < CAP {
            let delay = self.threshold().unwrap_or(self.normal);
            self.mode = Mode::Extended((delay * 2).min(CAP));
            self.until = now + HOUR;
        }
    }

    pub fn choose(&mut self, minutes: i32, snooze: bool, now: Duration) {
        self.automatic = None;
        if minutes <= 0 {
            self.mode = Mode::Normal;
            return;
        }
        let seconds = minutes as u64 * 60;
        if snooze {
            self.mode = Mode::Snoozed;
            self.until = now + Duration::from_secs(seconds);
        } else {
            self.mode = Mode::Selected(seconds);
            self.until = now + HOUR;
        }
    }

    pub fn labels(&self, now: Duration) -> (String, String, String) {
        let remaining = self.until.saturating_sub(now).as_secs().div_ceil(60);
        let normal = duration(self.normal);
        let (button, detail) = match self.mode {
            Mode::Normal => (
                format!("IDLE {normal}"),
                "Doubles the delay after a quick dismissal".to_string(),
            ),
            Mode::Selected(s) => (
                format!("IDLE {}", duration(s)),
                format!("Temporary delay · {remaining} min left"),
            ),
            Mode::Extended(s) => (
                format!("IDLE {}", duration(s)),
                format!("Quick dismissal · extended for {remaining} min"),
            ),
            Mode::Snoozed => (
                format!("PAUSED {remaining}m"),
                format!("Automatic opening paused · {remaining} min left"),
            ),
        };
        (button, detail, normal)
    }
}

fn duration(s: u64) -> String {
    match (s / 60, s % 60) {
        (0, seconds) => format!("{seconds}s"),
        (minutes, 0) => format!("{minutes}m"),
        (minutes, seconds) => format!("{minutes}m {seconds}s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const T: Duration = Duration::from_secs(100);

    #[test]
    fn quick_auto_dismissals_double_once_each_and_stop_at_thirty_minutes() {
        let mut delay = Delay::default();
        delay.sync(60, T);
        for seconds in [120, 240, 480, 960, 1800, 1800] {
            delay.shown(true, T);
            delay.dismissed(T + QUICK);
            delay.dismissed(T + QUICK);
            assert_eq!(delay.threshold(), Some(seconds));
        }
        delay.shown(false, T);
        delay.dismissed(T);
        assert_eq!(delay.threshold(), Some(1800));
        delay.shown(true, T);
        delay.dismissed(T + QUICK + Duration::from_millis(1));
        assert_eq!(delay.threshold(), Some(60));
        delay.sync(3600, T);
        delay.shown(true, T);
        delay.dismissed(T);
        assert_eq!(delay.threshold(), Some(3600));
    }

    #[test]
    fn overrides_expire_or_reset_without_changing_the_default() {
        let mut delay = Delay::default();
        delay.sync(90, T);
        delay.shown(false, T);
        delay.dismissed(T);
        assert_eq!(delay.threshold(), Some(90));
        delay.shown(true, T);
        delay.dismissed(T);
        assert_eq!(delay.threshold(), Some(180));
        delay.sync(90, T + HOUR);
        assert_eq!(delay.threshold(), Some(90));
        delay.choose(5, false, T);
        delay.shown(true, T);
        delay.dismissed(T);
        assert_eq!(delay.threshold(), Some(300));
        delay.sync(90, T + HOUR);
        assert_eq!(delay.threshold(), Some(90));
        delay.choose(15, true, T);
        delay.sync(90, T + Duration::from_secs(899));
        assert_eq!(delay.threshold(), None);
        delay.sync(90, T + Duration::from_secs(900));
        assert_eq!(delay.threshold(), Some(90));
        delay.choose(30, true, T);
        delay.choose(0, false, T);
        assert_eq!(delay.threshold(), Some(90));
        delay.choose(30, true, T);
        delay.sync(60, T);
        assert_eq!(delay.threshold(), Some(60));
    }
}
