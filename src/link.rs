//! Ableton-Link-Sitzung über das lokale Netzwerk.

use rusty_link::{AblLink, SessionState};

pub struct Link {
    link: AblLink,
    session: SessionState,
}

impl Link {
    pub fn new() -> Self {
        Self { link: AblLink::new(120.0), session: SessionState::new() }
    }

    pub fn enabled(&self) -> bool {
        self.link.is_enabled()
    }

    pub fn peers(&self) -> u64 {
        self.link.num_peers()
    }

    pub fn enable(&mut self, on: bool, bpm: f64) {
        if on && !self.enabled() {
            self.set_tempo(bpm);
        }
        self.link.enable(on);
    }

    pub fn set_tempo(&mut self, bpm: f64) {
        self.link.capture_app_session_state(&mut self.session);
        self.session.set_tempo(safe_tempo(bpm), self.link.clock_micros());
        self.link.commit_app_session_state(&self.session);
    }

    /// Aktuelles Tempo und Beat-Position (Takt zu vier Schlägen).
    pub fn now(&mut self) -> (f64, f64) {
        self.link.capture_app_session_state(&mut self.session);
        (self.session.tempo(), self.session.beat_at_time(self.link.clock_micros(), 4.0))
    }
}

fn safe_tempo(bpm: f64) -> f64 {
    if bpm.is_finite() && bpm > 0.0 { bpm.clamp(20.0, 300.0) } else { 120.0 }
}

#[cfg(test)]
mod tests {
    use super::safe_tempo;

    #[test]
    fn tempo_is_clamped_to_link_limits() {
        assert_eq!(safe_tempo(10.0), 20.0);
        assert_eq!(safe_tempo(301.0), 300.0);
        assert_eq!(safe_tempo(f64::NAN), 120.0);
        assert_eq!(safe_tempo(0.0), 120.0);
    }
}
