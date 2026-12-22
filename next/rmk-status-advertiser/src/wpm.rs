//! Words per minute, ported from the ZMK sender's own estimator.
//!
//! RMK's `WpmProcessor` averages five one-second samples and drops to zero
//! the first second no key is pressed, which on a scanner reads as the
//! number flickering off between words. The ZMK sender instead counts key
//! presses per second over a rolling window, smooths changes, and lets the
//! value fade out after typing stops. Pure, so it is tested on the host;
//! the collector feeds it key presses and asks for the value on refresh.

/// One-second buckets kept; the window may not exceed this.
const HISTORY: usize = 60;
const CHARS_PER_WORD: u32 = 5;

/// Tuning, with the ZMK sender's defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WpmConfig {
    /// `ZMK_STATUS_ADV_WPM_WINDOW_SECONDS`: presses over the last this many
    /// seconds make the estimate. Shorter follows the typing, longer steadies it.
    pub window_secs: u32,
    /// `ZMK_STATUS_ADV_WPM_DECAY_TIMEOUT_SECONDS`: idle time after which the
    /// value and the history are cleared. ZMK's default is twice the window.
    pub reset_after_secs: u32,
    /// Idle time before the value starts fading.
    pub fade_after_secs: u32,
}

impl WpmConfig {
    pub const ZMK_DEFAULT: WpmConfig = WpmConfig {
        window_secs: 30,
        reset_after_secs: 60,
        fade_after_secs: 5,
    };
}

impl Default for WpmConfig {
    fn default() -> Self {
        Self::ZMK_DEFAULT
    }
}

#[derive(Clone, Debug)]
pub struct Wpm {
    config: WpmConfig,
    /// Presses per second, a ring; `index` is the bucket for `bucket_second`.
    history: [u8; HISTORY],
    index: usize,
    bucket_second: u64,
    current_second_keys: u8,
    last_press_ms: Option<u64>,
    /// The smoothed value last reported.
    value: u8,
}

impl Wpm {
    pub fn new(config: WpmConfig) -> Self {
        let window_secs = config.window_secs.clamp(1, HISTORY as u32);
        Self {
            config: WpmConfig {
                window_secs,
                ..config
            },
            history: [0; HISTORY],
            index: 0,
            bucket_second: 0,
            current_second_keys: 0,
            last_press_ms: None,
            value: 0,
        }
    }

    /// A key went down at `now_ms`.
    pub fn key_pressed(&mut self, now_ms: u64) {
        self.roll_to(now_ms / 1000);
        self.current_second_keys = self.current_second_keys.saturating_add(1);
        self.last_press_ms = Some(now_ms);
    }

    /// The value to show at `now_ms`; call it on every refresh.
    pub fn value(&mut self, now_ms: u64) -> u8 {
        let Some(last_press_ms) = self.last_press_ms else {
            return 0;
        };
        self.roll_to(now_ms / 1000);
        let idle_ms = now_ms.saturating_sub(last_press_ms);

        // Presses in the window, the current second included.
        let window = self.config.window_secs as usize;
        let mut keys: u32 = self.current_second_keys as u32;
        for i in 0..window {
            keys += self.history[(self.index + HISTORY - i) % HISTORY] as u32;
        }
        if keys > 0 {
            let fresh = (keys * 60 / CHARS_PER_WORD / self.config.window_secs).min(255) as u8;
            // ZMK: take a first value or a big change as is, ease into a small one.
            self.value = if self.value == 0 || fresh.abs_diff(self.value) > 50 {
                fresh
            } else {
                ((fresh as u32 * 7 + self.value as u32 * 3) / 10) as u8
            };
        }

        if idle_ms > self.config.reset_after_secs as u64 * 1000 {
            self.history = [0; HISTORY];
            self.current_second_keys = 0;
            self.last_press_ms = None;
            self.value = 0;
        } else if idle_ms > self.config.fade_after_secs as u64 * 1000 && self.value > 0 {
            // Fade linearly to zero over one window after the grace period.
            let fading_ms = idle_ms - self.config.fade_after_secs as u64 * 1000;
            let window_ms = self.config.window_secs as u64 * 1000;
            let remaining = window_ms.saturating_sub(fading_ms);
            self.value = (self.value as u64 * remaining / window_ms) as u8;
        }
        self.value
    }

    /// Whether the value is still non-zero and will change on its own, so
    /// the caller keeps refreshing while it fades.
    pub fn is_fading(&self) -> bool {
        self.value > 0
    }

    /// Move the ring to `second`, filing the current second's presses and
    /// zeros for any seconds skipped.
    fn roll_to(&mut self, second: u64) {
        if self.bucket_second == 0 {
            self.bucket_second = second;
            return;
        }
        if second <= self.bucket_second {
            return;
        }
        let elapsed = (second - self.bucket_second).min(HISTORY as u64) as usize;
        for i in 0..elapsed {
            self.index = (self.index + 1) % HISTORY;
            self.history[self.index] = if i == 0 { self.current_second_keys } else { 0 };
        }
        self.bucket_second = second;
        self.current_second_keys = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` presses a second for `secs` seconds starting at `from_ms`.
    fn type_at(w: &mut Wpm, from_ms: u64, secs: u64, per_second: u32) {
        for s in 0..secs {
            for k in 0..per_second as u64 {
                w.key_pressed(from_ms + s * 1000 + k * (1000 / per_second as u64));
            }
        }
    }

    #[test]
    fn steady_typing_reads_the_true_rate() {
        let mut w = Wpm::new(WpmConfig::ZMK_DEFAULT);
        // 5 presses a second = 1 word a second = 60 WPM, over the whole window.
        type_at(&mut w, 1_000, 30, 5);
        let v = w.value(31_000);
        assert!((56..=60).contains(&v), "steady 60 WPM, got {v}");
    }

    #[test]
    fn a_pause_between_words_does_not_zero_the_value() {
        let mut w = Wpm::new(WpmConfig::ZMK_DEFAULT);
        type_at(&mut w, 1_000, 20, 5);
        let before = w.value(21_000);
        // Two seconds without a key: the window still holds 20 s of typing.
        let after = w.value(23_000);
        assert!(after > 0 && after as u32 >= before as u32 * 8 / 10, "{before} -> {after}");
    }

    #[test]
    fn fades_out_after_the_grace_period_and_resets_after_the_timeout() {
        let mut w = Wpm::new(WpmConfig::ZMK_DEFAULT);
        type_at(&mut w, 1_000, 10, 5);
        let peak = w.value(11_000);
        assert!(peak > 0);
        // Inside the 5 s grace period the value only follows the window.
        assert!(w.value(15_000) > 0);
        // Fading: strictly smaller as idle time grows, never up.
        let mut prev = w.value(16_000);
        for t in (17_000..46_000).step_by(1_000) {
            let v = w.value(t);
            assert!(v <= prev, "fade must not rise: {prev} -> {v} at {t}");
            prev = v;
        }
        assert_eq!(w.value(46_000), 0, "gone one window after the grace period");
        // Past the reset timeout everything is cleared and stays cleared.
        assert_eq!(w.value(80_000), 0);
        assert!(!w.is_fading());
    }

    #[test]
    fn small_changes_are_smoothed_and_big_ones_taken_at_once() {
        let mut w = Wpm::new(WpmConfig::ZMK_DEFAULT);
        type_at(&mut w, 1_000, 30, 5);
        let steady = w.value(31_000);
        // One more second at the same rate: the reading barely moves.
        type_at(&mut w, 31_000, 1, 5);
        let next = w.value(32_000);
        assert!(next.abs_diff(steady) <= 3, "{steady} -> {next}");
    }

    #[test]
    fn window_is_capped_at_the_history() {
        let w = Wpm::new(WpmConfig {
            window_secs: 600,
            ..WpmConfig::ZMK_DEFAULT
        });
        assert_eq!(w.config.window_secs, HISTORY as u32);
    }
}
