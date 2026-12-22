//! Display-only near-full estimate for the existing 4.2 V single-cell boards.
//! This does not detect charger termination and must not control charging or
//! publish a charge-complete state to the host. The thresholds are initial UI
//! policy values, not calibrated battery specifications.

pub const NEAR_FULL_MV: u16 = 4_150;
pub const STABLE_SPAN_MV: u16 = 30;
pub const QUALIFY_MS: u64 = 10 * 60_000;
pub const REARM_MV: u16 = 4_050;
pub const REARM_MS: u64 = 2 * 60_000;
// Existing battery-only ADC cadence is 30 s. Missing samples cannot earn time.
pub const MAX_SAMPLE_GAP_MS: u64 = 90_000;

/// nRF SAADC default: 12 bits, 0.6 V reference, gain 1/6. Unlike the displayed
/// integer percentage, raw ADC samples continue even at an unchanged level.
pub fn battery_mv(raw: u16, measured: u32, total: u32) -> Option<u16> {
    if raw == 0 || raw > 4095 || measured == 0 || total < measured {
        return None;
    }
    let mv = u64::from(raw) * 3_600 * u64::from(total) / (4_096 * u64::from(measured));
    // Reject invalid/railed readings and the charger's typical no-cell voltage.
    // This plausibility check is not a reliable battery-presence detector.
    (2_500..=4_250).contains(&mv).then_some(mv as u16)
}

#[derive(Debug)]
pub struct ChargeEstimate {
    full: bool,
    filtered_mv: Option<u16>,
    last_sample_ms: Option<u64>,
    qualifying_since: Option<u64>,
    range_min: u16,
    range_max: u16,
    low_since: Option<u64>,
}

impl ChargeEstimate {
    pub const fn new() -> Self {
        Self {
            full: false,
            filtered_mv: None,
            last_sample_ms: None,
            qualifying_since: None,
            range_min: 0,
            range_max: 0,
            low_since: None,
        }
    }

    pub fn is_full(&self) -> bool {
        self.full
    }

    /// Called only for fresh measurements while VBUS is present. Completion is
    /// never advanced by LED timers or an unchanged cached battery percentage.
    pub fn observe(&mut self, mv: Option<u16>, now_ms: u64) {
        let Some(mv) = mv.filter(|v| (2_500..=4_250).contains(v)) else {
            *self = Self::new();
            return;
        };
        if let Some(last) = self.last_sample_ms {
            if now_ms < last || now_ms.saturating_sub(last) > MAX_SAMPLE_GAP_MS {
                *self = Self::new();
            } else if now_ms == last {
                return;
            }
        }
        self.last_sample_ms = Some(now_ms);
        let filtered = self
            .filtered_mv
            .map_or(mv, |old| ((3 * u32::from(old) + u32::from(mv)) / 4) as u16);
        self.filtered_mv = Some(filtered);

        if self.full {
            // Voltage relaxation after charging must not repeatedly replay the
            // notification. Re-arm only after a sustained, substantial fall.
            if filtered < REARM_MV && mv < REARM_MV {
                let start = *self.low_since.get_or_insert(now_ms);
                if now_ms.saturating_sub(start) >= REARM_MS {
                    self.full = false;
                    self.low_since = None;
                    self.qualifying_since = None;
                }
            } else {
                self.low_since = None;
            }
            return;
        }

        if filtered < NEAR_FULL_MV || mv < NEAR_FULL_MV {
            self.qualifying_since = None;
            return;
        }
        let start = *self.qualifying_since.get_or_insert_with(|| {
            self.range_min = filtered;
            self.range_max = filtered;
            now_ms
        });
        self.range_min = self.range_min.min(filtered);
        self.range_max = self.range_max.max(filtered);
        if self.range_max - self.range_min > STABLE_SPAN_MV {
            self.qualifying_since = Some(now_ms);
            self.range_min = filtered;
            self.range_max = filtered;
        } else if now_ms.saturating_sub(start) >= QUALIFY_MS {
            self.full = true;
            self.qualifying_since = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(estimate: &mut ChargeEstimate, mv: u16, from: u64, through: u64) {
        for time in (from..=through).step_by(30_000) {
            estimate.observe(Some(mv), time);
        }
    }

    #[test]
    fn adc_conversion_respects_each_board_divider() {
        for (raw, measured, total) in [(3186, 2000, 3000), (3406, 2000, 2806)] {
            let mv = battery_mv(raw, measured, total).unwrap();
            assert!((4_199..=4_201).contains(&mv), "{mv}");
        }
        for (raw, measured, total) in [
            (0, 2000, 3000),
            (65535, 2000, 3000),
            (3200, 0, 3000),
            (3200, 3000, 2000),
            (4095, 2000, 3000),
        ] {
            assert_eq!(battery_mv(raw, measured, total), None);
        }
    }

    #[test]
    fn stable_near_full_voltage_requires_ten_minutes_of_samples() {
        let mut e = ChargeEstimate::new();
        feed(&mut e, 4_180, 0, QUALIFY_MS - 30_000);
        assert!(!e.is_full());
        e.observe(Some(4_180), QUALIFY_MS);
        assert!(e.is_full());
    }

    #[test]
    fn lower_voltage_never_qualifies_even_after_hours() {
        let mut e = ChargeEstimate::new();
        feed(&mut e, 4_140, 0, 3 * 60 * 60_000);
        assert!(!e.is_full());
    }

    #[test]
    fn isolated_high_sample_and_missing_samples_cannot_complete() {
        let mut e = ChargeEstimate::new();
        e.observe(Some(4_200), 0);
        e.observe(Some(4_200), QUALIFY_MS);
        assert!(!e.is_full());
        feed(&mut e, 4_000, QUALIFY_MS + 30_000, QUALIFY_MS * 2);
        assert!(!e.is_full());
    }

    #[test]
    fn invalid_reading_resets_qualification_and_completed_estimate() {
        for invalid in [None, Some(0), Some(4_300)] {
            let mut e = ChargeEstimate::new();
            feed(&mut e, 4_180, 0, QUALIFY_MS - 30_000);
            e.observe(invalid, QUALIFY_MS);
            e.observe(Some(4_180), QUALIFY_MS + 30_000);
            assert!(!e.is_full());
            feed(&mut e, 4_180, QUALIFY_MS + 60_000, QUALIFY_MS * 2 + 30_000);
            assert!(e.is_full());
            e.observe(invalid, QUALIFY_MS * 2 + 60_000);
            assert!(!e.is_full());
        }
    }

    #[test]
    fn rising_voltage_restarts_the_stability_window() {
        let mut e = ChargeEstimate::new();
        for time in (0..=QUALIFY_MS).step_by(30_000) {
            e.observe(Some(4_150 + (time / 10_000) as u16), time);
        }
        assert!(!e.is_full()); // 60 mV rise, despite staying above the threshold.
        feed(&mut e, 4_210, QUALIFY_MS + 30_000, QUALIFY_MS * 3);
        assert!(e.is_full());
    }

    #[test]
    fn completed_estimate_survives_relaxation_but_rearms_after_sustained_drop() {
        let mut e = ChargeEstimate::new();
        feed(&mut e, 4_180, 0, QUALIFY_MS);
        feed(&mut e, 4_100, QUALIFY_MS + 30_000, QUALIFY_MS * 2);
        assert!(e.is_full());
        feed(&mut e, 3_950, QUALIFY_MS * 2 + 30_000, QUALIFY_MS * 2 + 10 * 30_000);
        assert!(!e.is_full());
        feed(&mut e, 4_180, QUALIFY_MS * 3, QUALIFY_MS * 5);
        assert!(e.is_full());
    }
}
