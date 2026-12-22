//! When to refresh the advertisement, ported from the ZMK sender's
//! `adv_work_handler` / `get_current_update_interval` / burst logic. (ZMK's
//! name-in-AD rotation is not here: RMK's beacon task does that itself, on a
//! timer, so the payload stays on the air while idle.)
//!
//! Pure: time comes in as milliseconds, decisions go out as "refresh now, and
//! come back in N ms". The RMK-side task owns the clock and the radio; this
//! owns the policy, and is tested on the host.

/// Intervals and counts, with ZMK's `CONFIG_ZMK_STATUS_ADV_*` defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    /// `ZMK_STATUS_ADV_ACTIVE_INTERVAL_MS`: refresh period while keys are being pressed.
    pub active_ms: u32,
    /// `ZMK_STATUS_ADV_IDLE_INTERVAL_MS`: refresh period once typing has stopped.
    pub idle_ms: u32,
    /// `ZMK_STATUS_ADV_ACTIVITY_TIMEOUT_MS`: silence after the last key press
    /// before the sender is considered idle.
    pub activity_timeout_ms: u32,
    /// `BURST_COUNT`: refreshes in a burst after a high-priority change.
    pub burst_count: u8,
    /// `BURST_INTERVAL_MS`: spacing of those refreshes.
    pub burst_interval_ms: u32,
}

impl Timing {
    pub const ZMK_DEFAULT: Timing = Timing {
        active_ms: 200,
        idle_ms: 30_000,
        activity_timeout_ms: 5_000,
        burst_count: 5,
        burst_interval_ms: 15,
    };
}

impl Default for Timing {
    fn default() -> Self {
        Self::ZMK_DEFAULT
    }
}

/// What the keyboard is connected to. With nothing connected the sender
/// stays at the idle rate no matter how much is typed — nobody is listening
/// to the keys, so the scanner can wait.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Links {
    pub ble_connected: bool,
    pub usb_hid_ready: bool,
}

impl Links {
    fn any(&self) -> bool {
        self.ble_connected || self.usb_hid_ready
    }
}

/// How fast the sender is going.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    /// A high-priority change is being repeated.
    Burst,
    /// Keys are being pressed.
    Active,
    /// Nothing happening, or nothing connected.
    Idle,
}

/// The outcome of one refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refresh {
    /// Milliseconds until the next refresh.
    pub next_in_ms: u32,
    /// This refresh is part of a burst.
    pub in_burst: bool,
    pub rate: Rate,
}

#[derive(Clone, Debug)]
pub struct Scheduler {
    timing: Timing,
    last_activity_ms: u64,
    active: bool,
    burst_remaining: u8,
}

impl Scheduler {
    /// Starts active with a boot burst queued, as ZMK's `init_prospector_status`
    /// does so the scanner picks the keyboard up as soon as it is on the air.
    pub fn new(timing: Timing, now_ms: u64) -> Self {
        Self {
            timing,
            last_activity_ms: now_ms,
            active: true,
            burst_remaining: timing.burst_count,
        }
    }

    pub fn timing(&self) -> &Timing {
        &self.timing
    }

    /// A key went down. Returns `true` when this wakes the sender from idle,
    /// in which case the caller refreshes immediately instead of waiting out
    /// the idle interval.
    pub fn key_pressed(&mut self, now_ms: u64) -> bool {
        self.last_activity_ms = now_ms;
        let woke = !self.active;
        self.active = true;
        woke
    }

    /// A high-priority change (layer, modifier, profile): queue a burst. The
    /// caller refreshes immediately; the burst spacing comes back from
    /// [`refresh`](Self::refresh).
    pub fn request_burst(&mut self) {
        self.burst_remaining = self.timing.burst_count;
    }

    /// Whether the sender counts as active at `now_ms`, applying the activity
    /// timeout.
    pub fn is_active(&mut self, now_ms: u64) -> bool {
        if self.active
            && now_ms.saturating_sub(self.last_activity_ms) > self.timing.activity_timeout_ms as u64
        {
            self.active = false;
        }
        self.active
    }

    /// Account for one refresh happening now and say when the next is due.
    pub fn refresh(&mut self, now_ms: u64, links: Links) -> Refresh {
        let active = self.is_active(now_ms);
        let in_burst = self.burst_remaining > 0;

        let rate = if in_burst {
            self.burst_remaining -= 1;
            Rate::Burst
        } else if links.any() && active {
            Rate::Active
        } else {
            Rate::Idle
        };
        let next_in_ms = match rate {
            Rate::Burst => self.timing.burst_interval_ms,
            Rate::Active => self.timing.active_ms,
            Rate::Idle => self.timing.idle_ms,
        };

        Refresh {
            next_in_ms,
            in_burst,
            rate,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Timing = Timing::ZMK_DEFAULT;
    const CONNECTED: Links = Links {
        ble_connected: true,
        usb_hid_ready: false,
    };
    const ALONE: Links = Links {
        ble_connected: false,
        usb_hid_ready: false,
    };

    #[test]
    fn boots_with_a_burst_then_settles_to_the_active_rate() {
        let mut s = Scheduler::new(T, 0);
        for i in 0..5 {
            let r = s.refresh(i * 15, CONNECTED);
            assert!(r.in_burst, "refresh {i} is part of the boot burst");
            assert_eq!(r.next_in_ms, 15);
        }
        let r = s.refresh(100, CONNECTED);
        assert!(!r.in_burst);
        assert_eq!(r.next_in_ms, 200, "active, connected: 200 ms");
    }

    #[test]
    fn goes_idle_after_the_activity_timeout_and_wakes_on_a_key() {
        let mut s = Scheduler::new(T, 0);
        s.burst_remaining = 0;
        assert_eq!(
            s.refresh(5_000, CONNECTED).next_in_ms,
            200,
            "exactly at the timeout is still active"
        );
        assert_eq!(
            s.refresh(5_001, CONNECTED).next_in_ms,
            30_000,
            "one ms past it is idle"
        );
        assert!(
            s.key_pressed(60_000),
            "a key press while idle reports the wake-up"
        );
        assert!(!s.key_pressed(60_100), "a key press while active does not");
        assert_eq!(s.refresh(60_200, CONNECTED).next_in_ms, 200);
    }

    #[test]
    fn rate_follows_burst_then_activity_then_idle() {
        let mut s = Scheduler::new(T, 0);
        assert_eq!(s.refresh(0, CONNECTED).rate, Rate::Burst);
        for i in 1..5 {
            s.refresh(i * 15, CONNECTED);
        }
        assert_eq!(s.refresh(100, CONNECTED).rate, Rate::Active);
        // Past the activity timeout: idle, even while connected.
        assert_eq!(s.refresh(100 + 5_001, CONNECTED).rate, Rate::Idle);
        // A key press brings it back; with nothing connected it stays idle.
        s.key_pressed(6_000);
        assert_eq!(s.refresh(6_000, CONNECTED).rate, Rate::Active);
        assert_eq!(s.refresh(6_200, ALONE).rate, Rate::Idle);
    }

    #[test]
    fn unconnected_keyboard_stays_at_the_idle_rate_even_while_typing() {
        let mut s = Scheduler::new(T, 0);
        s.burst_remaining = 0;
        s.key_pressed(100);
        assert_eq!(s.refresh(200, ALONE).next_in_ms, 30_000);
        let usb = Links {
            ble_connected: false,
            usb_hid_ready: true,
        };
        assert_eq!(
            s.refresh(300, usb).next_in_ms,
            200,
            "USB counts as connected"
        );
    }

    #[test]
    fn a_requested_burst_runs_its_count_then_returns_to_the_schedule() {
        let mut s = Scheduler::new(T, 0);
        s.burst_remaining = 0;
        s.request_burst();
        let bursts = (0..10)
            .map(|i| s.refresh(i * 15, CONNECTED))
            .filter(|r| r.in_burst)
            .count();
        assert_eq!(bursts, 5);
    }
}
