//! The sink follows the wheel immediately. Connect only needs the final level.
use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_millis(140);
const ECHO: Duration = Duration::from_millis(1200);
const CONFIRM: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct VolumeSync {
    mirrored: Option<u8>,
    local: Option<(u8, Instant)>,
    sent: Option<Instant>,
    candidate: Option<(u8, Instant)>,
}

impl VolumeSync {
    /// Called before draining incoming events so the user's latest input wins.
    pub fn outgoing(&mut self, value: u8, now: Instant) -> Option<u8> {
        if self.mirrored == Some(value) {
            self.local = None;
            return None;
        }
        self.candidate = None;
        if self.local.map(|v| v.0) != Some(value) {
            self.local = Some((value, now));
        }
        let (_, since) = self.local?;
        (self.mirrored.is_none() || now.saturating_duration_since(since) >= SETTLE).then_some(value)
    }

    pub fn sent(&mut self, value: u8, now: Instant) {
        self.mirrored = Some(value);
        self.sent = Some(now);
        self.local = None;
        self.candidate = None;
    }

    // A volume notification can be an intermediate wheel step arriving late.
    // Soloist requests a fresh playback state after a burst of notifications.
    pub fn notified(&mut self, value: u8, now: Instant) {
        self.candidate = None;
        if value > 100
            || self.local.is_some()
            || self.mirrored.is_none()
            || self.mirrored == Some(value)
            || self
                .sent
                .is_some_and(|t| now.saturating_duration_since(t) < ECHO)
        {
            return;
        }
        self.candidate = Some((value, now));
    }

    pub fn confirmed(&mut self, value: u8, now: Instant) -> Option<u8> {
        let (requested, at) = self.candidate?;
        if now.saturating_duration_since(at) > CONFIRM {
            self.candidate = None;
            return None;
        }
        if requested != value {
            return None;
        }
        self.candidate = None;
        self.mirrored = Some(value);
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_burst_and_delayed_echo_do_not_move_volume_back() {
        let mut sync = VolumeSync::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        sync.sent(35, start);
        for (i, level) in [37, 39, 41, 43].into_iter().enumerate() {
            assert_eq!(sync.outgoing(level, at(2000 + i as u64 * 60)), None);
        }
        sync.notified(35, at(2200));
        assert_eq!(sync.outgoing(43, at(2350)), Some(43));
        sync.sent(43, at(2350));
        sync.notified(37, at(2850));
        assert_eq!(sync.confirmed(37, at(3100)), None);
        sync.notified(39, at(3900));
        assert_eq!(sync.confirmed(43, at(4150)), None);
        assert_eq!(sync.outgoing(43, at(4200)), None);
    }

    #[test]
    fn phone_changes_need_confirmation_and_are_not_sent_back() {
        let mut sync = VolumeSync::default();
        let start = Instant::now();
        sync.sent(50, start);
        let now = start + Duration::from_secs(3);
        sync.notified(47, now);
        sync.notified(44, now);
        assert_eq!(sync.confirmed(47, now), None);
        assert_eq!(sync.confirmed(44, now), Some(44));
        assert_eq!(sync.outgoing(44, now), None);
        sync.notified(0, now);
        assert_eq!(sync.confirmed(0, now), Some(0));
        sync.notified(60, now);
        sync.outgoing(2, now);
        assert_eq!(sync.confirmed(60, now), None);
    }
}
