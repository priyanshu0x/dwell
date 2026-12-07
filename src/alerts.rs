//! Delivering widget alerts: when, and as what. Widgets say what happened;
//! this decides whether now is a good moment, holds an alert while a
//! fullscreen app or Windows' quiet modes have the screen, and drops it when
//! the workstation is locked (Windows would replay a pile of notifications on
//! unlock; the widget explains itself once the user is back).

use crate::widgets::{Alert, Chime};
use std::sync::OnceLock;
use std::time::Instant;

/// The moment an alert would be delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    pub locked: bool,
    /// A fullscreen app the user doesn't want interrupted, presentation mode
    /// or quiet hours.
    pub quiet: bool,
}

#[derive(Default)]
pub struct Queue {
    waiting: Vec<(&'static str, Alert)>,
}

impl Queue {
    /// A newer alert from the same widget replaces one still waiting.
    pub fn push(&mut self, widget: &'static str, alert: Alert) {
        self.waiting.retain(|(owner, _)| *owner != widget);
        self.waiting.push((widget, alert));
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    /// The alerts to deliver now; the rest keep waiting or are dropped.
    pub fn due(&mut self, moment: Moment, now: Instant) -> Vec<Alert> {
        self.waiting.retain(|(_, alert)| alert.expires > now);
        if moment.locked {
            self.waiting.clear();
            return Vec::new();
        }
        if moment.quiet {
            return Vec::new();
        }
        self.waiting.drain(..).map(|(_, alert)| alert).collect()
    }
}

const RATE: u32 = 22_050;

/// A soft two-note bell as a WAV image, made once per kind.
pub fn wav(chime: Chime) -> &'static [u8] {
    static FINISH: OnceLock<Vec<u8>> = OnceLock::new();
    static BEGIN: OnceLock<Vec<u8>> = OnceLock::new();
    // G5 and C5: falling for "done, rest", rising for "begin".
    match chime {
        Chime::Finish => FINISH.get_or_init(|| bell(&[783.99, 523.25])),
        Chime::Begin => BEGIN.get_or_init(|| bell(&[523.25, 783.99])),
    }
}

fn bell(notes: &[f32]) -> Vec<u8> {
    const STEP: f32 = 0.2;
    const RING: f32 = 0.9;
    let length = ((STEP * (notes.len() - 1) as f32 + RING) * RATE as f32) as usize;
    let mut mix = vec![0f32; length];
    for (index, frequency) in notes.iter().enumerate() {
        let start = (STEP * index as f32 * RATE as f32) as usize;
        for (offset, sample) in mix[start..].iter_mut().enumerate() {
            let t = offset as f32 / RATE as f32;
            if t > RING {
                break;
            }
            // A few ms of attack avoids a click; the decay makes it ring.
            let envelope = (t / 0.006).min(1.0) * (-4.0 * t / RING).exp();
            let phase = std::f32::consts::TAU * frequency * t;
            *sample += envelope * (phase.sin() + 0.25 * (2.0 * phase).sin() + 0.08 * (3.0 * phase).sin());
        }
    }
    // Quiet on purpose: Windows' own volume does the rest.
    let gain = 0.22 * i16::MAX as f32;
    let data: Vec<u8> = mix.iter().flat_map(|sample| ((sample * gain).clamp(-32_767.0, 32_767.0) as i16).to_le_bytes()).collect();
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend(data);
    wav
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn alert(title: &str, lasts: Duration) -> Alert {
        Alert { title: title.into(), body: String::new(), chime: None, toast: true, show_dashboard: false, expires: Instant::now() + lasts }
    }

    const OPEN: Moment = Moment { locked: false, quiet: false };

    #[test]
    fn alerts_wait_out_quiet_moments_and_expire() {
        let mut queue = Queue::default();
        queue.push("pomodoro", alert("a", Duration::from_secs(60)));
        let now = Instant::now();
        assert!(queue.due(Moment { locked: false, quiet: true }, now).is_empty());
        assert_eq!(queue.due(OPEN, now)[0].title, "a");
        assert!(queue.is_empty());

        queue.push("pomodoro", alert("old", Duration::from_secs(1)));
        assert!(queue.due(OPEN, now + Duration::from_secs(2)).is_empty());
    }

    #[test]
    fn a_lock_drops_what_waits_and_newer_alerts_replace_older() {
        let mut queue = Queue::default();
        queue.push("pomodoro", alert("first", Duration::from_secs(60)));
        queue.push("pomodoro", alert("second", Duration::from_secs(60)));
        queue.push("calendar", alert("other", Duration::from_secs(60)));
        let titles: Vec<String> = queue.due(OPEN, Instant::now()).into_iter().map(|alert| alert.title).collect();
        assert_eq!(titles, ["second", "other"]);

        queue.push("pomodoro", alert("x", Duration::from_secs(60)));
        assert!(queue.due(Moment { locked: true, quiet: false }, Instant::now()).is_empty());
        assert!(queue.is_empty());
    }

    #[test]
    fn chimes_are_short_quiet_pcm() {
        let wav = wav(Chime::Finish);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        let seconds = (wav.len() - 44) as f32 / (RATE * 2) as f32;
        assert!((1.0..1.3).contains(&seconds), "{seconds}");
        let peak = wav[44..].chunks(2).map(|pair| i16::from_le_bytes([pair[0], pair[1]]).unsigned_abs()).max().unwrap();
        assert!(peak < i16::MAX as u16 / 2, "{peak}");
        assert_ne!(wav, super::wav(Chime::Begin));
    }
}
