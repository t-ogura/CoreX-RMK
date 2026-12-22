//! Event-driven status indications. Pairing follows its radio lifecycle.
//! USB power and low-battery indications repeat only while they are relevant;
//! normal battery operation and battery-powered sleep have no idle deadline.

#[path = "charge_estimate.rs"]
mod charge_estimate;
use charge_estimate::ChargeEstimate;
#[path = "led_custom.rs"]
pub mod custom;
pub use charge_estimate::battery_mv;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Off,
    Red,
    Green,
    Blue,
    Amber,
    Cyan,
    Magenta,
    White,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame(pub Color, pub Color);

pub const OFF: Frame = Frame(Color::Off, Color::Off);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    SplitDisconnected,
    SplitConnected,
    HostConnected,
    HostDisconnected,
    Profile(u8),
}

impl Notice {
    fn pattern(self) -> (Frame, u8, u64, u8) {
        use Color::*;
        match self {
            Self::SplitDisconnected => (Frame(Off, Blue), 3, 160, 1),
            Self::SplitConnected => (Frame(Off, Green), 2, 160, 1),
            Self::HostConnected => (Frame(Off, Green), 1, 500, 1),
            Self::HostDisconnected => (Frame(Off, Amber), 2, 160, 1),
            // Display profile 0 as one pulse, never as no indication.
            Self::Profile(id) => (Frame(Off, Blue), id.min(4) + 1, 180, 2),
        }
    }
}

/// Pairing owns both lights until the radio reports a result. This is separate
/// from ordinary split reconnection and PC Bluetooth notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingNotice {
    Open,
    Success,
    Failure,
}

#[derive(Debug)]
struct PairingAnimation {
    notice: PairingNotice,
    start_ms: u64,
}

/// Cornix-style local battery indication, below all existing notifications.
/// VBUS only proves external power: it must never imply a full/charging state.
/// The CoreX charger STAT output is not connected to the MCU.
/// Near-full voltage may acknowledge estimated completion for the LED only.
#[derive(Debug)]
struct PowerIndicator {
    usb_power: bool,
    low_battery: bool,
    second_led: bool,
    start_ms: u64,
    estimate: ChargeEstimate,
    full_ack_until: Option<u64>,
}

impl PowerIndicator {
    const fn new() -> Self {
        Self {
            usb_power: false,
            low_battery: false,
            second_led: false,
            start_ms: 0,
            estimate: ChargeEstimate::new(),
            full_ack_until: None,
        }
    }

    fn color(&self) -> Color {
        if self.usb_power {
            Color::Green
        } else if self.low_battery {
            Color::Red
        } else {
            Color::Off
        }
    }

    fn local_frame(&self, color: Color) -> Frame {
        if self.second_led {
            Frame(Color::Off, color)
        } else {
            Frame(color, Color::Off)
        }
    }

    fn sample(&mut self, now_ms: u64, sleeping: bool) -> (Frame, Option<u64>) {
        if self.usb_power && self.estimate.is_full() {
            // Start only when higher-priority pairing/connection notices yield
            // the LEDs. An estimate earned during pairing must not hide it.
            let until = *self.full_ack_until.get_or_insert(now_ms + 2_000);
            return if now_ms < until {
                (self.local_frame(Color::Green), Some(until))
            } else {
                (OFF, None)
            };
        }
        let color = self.color();
        if color == Color::Off || (sleeping && !self.usb_power) {
            return (OFF, None);
        }
        // The stock manual specifies slow green blinking, but not exact times.
        // Green: 1 s on / 1 s off; red: 0.5 s on / 1.5 s off.
        let on_ms = if self.usb_power { 1_000 } else { 500 };
        let elapsed = now_ms.saturating_sub(self.start_ms);
        let phase = elapsed % 2_000;
        let lit = phase < on_ms;
        let deadline = now_ms + if lit { on_ms - phase } else { 2_000 - phase };
        let frame = if !lit { OFF } else { self.local_frame(color) };
        (frame, Some(deadline))
    }
}

#[derive(Debug)]
pub struct Player {
    notice: Option<Notice>,
    start_ms: u64,
    sleeping: bool,
    pairing: Option<PairingAnimation>,
    power: PowerIndicator,
    pub custom: Option<custom::Custom>,
}

impl Player {
    pub const fn new() -> Self {
        Self {
            notice: None,
            start_ms: 0,
            sleeping: false,
            pairing: None,
            power: PowerIndicator::new(),
            custom: None,
        }
    }

    /// Cornix right: first LED; Cornix left: second LED.
    pub fn with_battery_led(mut self, second: bool) -> Self {
        self.power.second_led = second;
        self
    }

    pub fn set_usb_power(&mut self, powered: bool, now_ms: u64) {
        if self.power.usb_power != powered {
            self.power.estimate = ChargeEstimate::new();
            self.power.full_ack_until = None;
        }
        let previous = self.power.color();
        self.power.usb_power = powered;
        if self.power.color() != previous {
            self.power.start_ms = now_ms;
        }
    }

    pub fn observe_battery_voltage(&mut self, mv: Option<u16>, now_ms: u64) {
        if !self.power.usb_power {
            return;
        }
        let was_full = self.power.estimate.is_full();
        self.power.estimate.observe(mv, now_ms);
        if self.power.estimate.is_full() != was_full {
            self.power.full_ack_until = None;
            self.power.start_ms = now_ms;
        }
    }

    pub fn set_low_battery(&mut self, low: bool, now_ms: u64) {
        let previous = self.power.color();
        self.power.low_battery = low;
        if self.power.color() != previous {
            self.power.start_ms = now_ms;
        }
    }

    pub fn request(&mut self, notice: Notice, now_ms: u64) {
        self.expire(now_ms);
        // Do not append a host notice to the pairing result: keep its
        // green/amber acknowledgement unchanged. Only a live
        // power/battery indication may resume when that acknowledgement ends.
        if self.sleeping || self.pairing.is_some() {
            return;
        }
        if let Some(current) = self.notice {
            if current.pattern().3 > notice.pattern().3 {
                return;
            }
        }
        self.notice = Some(notice);
        self.start_ms = now_ms;
    }

    pub fn set_sleeping(&mut self, sleeping: bool) {
        self.sleeping = sleeping;
        if sleeping { if let Some(custom)=&mut self.custom { custom.sleep(); } }
        // Sleep/wake broadcasts can race with explicit pairing. Its own radio
        // lifecycle remains authoritative, so neither broadcast clears it.
        self.notice = None;
    }

    pub fn pairing(&mut self, notice: PairingNotice, now_ms: u64) {
        // The authoritative state may be sampled before its queued event arrives.
        // Do not restart the acknowledgement when the same result arrives twice.
        if self.pairing.as_ref().is_some_and(|current| current.notice == notice) {
            return;
        }
        self.sleeping = false;
        self.notice = None;
        self.pairing = Some(PairingAnimation {
            notice,
            start_ms: now_ms,
        });
    }

    pub fn pairing_is_open(&self) -> bool {
        self.pairing
            .as_ref()
            .is_some_and(|current| current.notice == PairingNotice::Open)
    }

    fn expire(&mut self, now_ms: u64) {
        if let Some(pairing) = &self.pairing {
            let duration = match pairing.notice {
                PairingNotice::Open => None,
                PairingNotice::Success => Some(2_000),
                // Three 500 ms pulses, with a 500 ms dark gap between each.
                PairingNotice::Failure => Some(2_500),
            };
            if duration.is_some_and(|duration| now_ms.saturating_sub(pairing.start_ms) >= duration) {
                self.pairing = None;
            }
        }
        if let Some(notice) = self.notice {
            let (_, pulses, width, _) = notice.pattern();
            let phases = u64::from(pulses) * 2 - 1;
            if now_ms.saturating_sub(self.start_ms) >= phases * width {
                self.notice = None;
            }
        }
    }

    pub fn sample(&mut self, now_ms: u64) -> (Frame, Option<u64>) {
        self.expire(now_ms);
        if let Some(pairing) = &self.pairing {
            if pairing.notice == PairingNotice::Success {
                return (Frame(Color::Green, Color::Green), Some(pairing.start_ms + 2_000));
            }
            let phase = now_ms.saturating_sub(pairing.start_ms) / 500;
            let color = if pairing.notice == PairingNotice::Open {
                Color::Blue
            } else {
                Color::Amber
            };
            let frame = if phase % 2 == 0 { Frame(color, color) } else { OFF };
            return (frame, Some(pairing.start_ms + (phase + 1) * 500));
        }
        let Some(notice) = self.notice else {
            let (mut frame, mut deadline)=self.power.sample(now_ms, self.sleeping);
            if !self.sleeping {
                if let Some(custom)=&self.custom {
                    let (extra, due)=custom.sample(now_ms);
                    // Layer owns LED 2. Low-battery warnings retain LED 1;
                    // Caps Lock, when selected, takes precedence over USB power.
                    frame.1=extra.1;
                    if extra.0!=Color::Off && (self.power.usb_power || !self.power.low_battery) { frame.0=extra.0; }
                    deadline=match (deadline,due) { (Some(a),Some(b))=>Some(a.min(b)), (a,b)=>a.or(b) };
                }
            }
            return (frame,deadline);
        };
        let (frame, _, width, _) = notice.pattern();
        let phase = now_ms.saturating_sub(self.start_ms) / width;
        let deadline = self.start_ms + (phase + 1) * width;
        (if phase % 2 == 0 { frame } else { OFF }, Some(deadline))
    }
}

/// Valid local measurements only, with hysteresis to avoid flickering near 20%.
#[derive(Debug)]
pub struct LowBattery {
    low: bool,
}

impl LowBattery {
    pub const fn new() -> Self {
        Self { low: false }
    }

    pub fn update(&mut self, level: Option<u8>, charging: bool) {
        if charging || level.is_none_or(|v| v > 100) {
            self.low = false;
            return;
        }
        let level = level.unwrap();
        if level <= 20 {
            self.low = true;
        } else if level >= 25 {
            self.low = false;
        }
    }

    pub fn is_low(&self) -> bool {
        self.low
    }
}

/// Two GRB pixels plus a final always-low PWM sample. nRF PWM at 16 MHz,
/// COUNTERTOP=20: 0=375 ns high; 1=875 ns high. The final sample's end-delay
/// provides a reset low longer than 280 us, including newer WS2812 revisions.
pub fn ws2812_words(frame: Frame) -> [u16; 49] {
    let mut words = [0x8000; 49];
    for (pixel, color) in [frame.0, frame.1].into_iter().enumerate() {
        let grb = match color {
            Color::Off => [0, 0, 0],
            Color::Red => [0, 8, 0],
            Color::Green => [8, 0, 0],
            Color::Blue => [0, 0, 8],
            Color::Amber => [4, 8, 0],
            Color::Cyan => [8, 0, 8],
            Color::Magenta => [0, 8, 8],
            Color::White => [8, 8, 8],
        };
        for (byte, value) in grb.into_iter().enumerate() {
            for bit in 0..8 {
                words[pixel * 24 + byte * 8 + bit] = 0x8000 | if value & (0x80 >> bit) != 0 { 14 } else { 6 };
            }
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_layer_resumes_after_notices_and_never_overrides_pairing_or_sleep() {
        let mut p=Player::new();
        let mut c=custom::Custom::new();let mut settings=custom::Settings(custom::DEFAULTS);
        settings.0[7]=2;settings.0[8]=1;
        c.refresh(settings,3,true,0);p.custom=Some(c);
        assert_eq!(p.sample(0),(Frame(Color::White,Color::Amber),None));
        p.request(Notice::HostConnected,0);
        assert_eq!(p.sample(1).0,Frame(Color::Off,Color::Green));
        assert_eq!(p.sample(500).0,Frame(Color::White,Color::Amber));
        p.pairing(PairingNotice::Open,600);
        assert_eq!(p.sample(1100).0,OFF);
        p.pairing(PairingNotice::Success,1200);
        assert_eq!(p.sample(1200).0,Frame(Color::Green,Color::Green));
        assert_eq!(p.sample(3200).0,Frame(Color::White,Color::Amber));
        p.set_sleeping(true);assert_eq!(p.sample(3300),(OFF,None));
        p.set_sleeping(false);assert_eq!(p.sample(3400).0,Frame(Color::White,Color::Amber));
        p.set_low_battery(true,3500);assert_eq!(p.sample(3500).0,Frame(Color::Red,Color::Amber));
    }

    fn near_full_samples(player: &mut Player, from: u64, through: u64) {
        for time in (from..=through).step_by(30_000) {
            player.observe_battery_voltage(Some(4_180), time);
        }
    }

    #[test]
    fn near_full_acknowledges_for_two_seconds_on_the_local_led_then_stays_off() {
        for second in [false, true] {
            let mut player = Player::new().with_battery_led(second);
            player.set_usb_power(true, 0);
            near_full_samples(&mut player, 0, charge_estimate::QUALIFY_MS);
            let time = charge_estimate::QUALIFY_MS;
            let green = if second {
                Frame(Color::Off, Color::Green)
            } else {
                Frame(Color::Green, Color::Off)
            };
            assert_eq!(player.sample(time), (green, Some(time + 2_000)));
            assert_eq!(player.sample(time + 1_999).0, green);
            assert_eq!(player.sample(time + 2_000), (OFF, None));
            near_full_samples(&mut player, time + 30_000, time * 2);
            // Repeated USB/percentage/wake events must not replay it.
            player.set_usb_power(true, time * 2);
            player.set_low_battery(false, time * 2);
            player.set_sleeping(false);
            assert_eq!(player.sample(time * 2), (OFF, None));
        }
    }

    #[test]
    fn timers_or_high_voltage_on_battery_alone_cannot_complete_the_estimate() {
        let mut player = Player::new();
        near_full_samples(&mut player, 0, charge_estimate::QUALIFY_MS);
        assert!(!player.power.estimate.is_full());
        assert_eq!(player.sample(charge_estimate::QUALIFY_MS), (OFF, None));
        player.set_usb_power(true, charge_estimate::QUALIFY_MS);
        player.observe_battery_voltage(Some(4_200), charge_estimate::QUALIFY_MS);
        for time in (charge_estimate::QUALIFY_MS..=charge_estimate::QUALIFY_MS * 3).step_by(1_000) {
            assert!(player.sample(time).1.is_some());
        }
        assert!(!player.power.estimate.is_full());
        player.observe_battery_voltage(Some(4_200), charge_estimate::QUALIFY_MS * 3);
        assert!(!player.power.estimate.is_full());
    }

    #[test]
    fn unplug_clears_a_pending_estimate_and_replug_requires_fresh_qualification() {
        let mut player = Player::new();
        player.set_usb_power(true, 0);
        near_full_samples(&mut player, 0, charge_estimate::QUALIFY_MS);
        player.set_usb_power(false, charge_estimate::QUALIFY_MS + 1);
        assert_eq!(player.sample(charge_estimate::QUALIFY_MS + 1), (OFF, None));
        let start = charge_estimate::QUALIFY_MS + 2;
        player.set_usb_power(true, start);
        near_full_samples(&mut player, start, start + charge_estimate::QUALIFY_MS - 30_000);
        assert!(!player.power.estimate.is_full());
        player.observe_battery_voltage(Some(4_180), start + charge_estimate::QUALIFY_MS);
        assert!(player.power.estimate.is_full());
    }

    #[test]
    fn estimate_waits_for_pairing_result_before_local_acknowledgement() {
        let mut player = Player::new();
        player.set_usb_power(true, 0);
        player.pairing(PairingNotice::Open, 0);
        near_full_samples(&mut player, 0, charge_estimate::QUALIFY_MS);
        let time = charge_estimate::QUALIFY_MS;
        assert_eq!(player.sample(time).0, Frame(Color::Blue, Color::Blue));
        player.pairing(PairingNotice::Success, time);
        assert_eq!(player.sample(time + 1_999).0, Frame(Color::Green, Color::Green));
        assert_eq!(
            player.sample(time + 2_000),
            (Frame(Color::Green, Color::Off), Some(time + 4_000))
        );
        assert_eq!(player.sample(time + 4_000), (OFF, None));
    }

    #[test]
    fn invalid_voltage_resumes_blinking_and_usb_sleep_allows_full_acknowledgement() {
        let mut player = Player::new();
        player.set_usb_power(true, 0);
        player.set_sleeping(true);
        near_full_samples(&mut player, 0, charge_estimate::QUALIFY_MS);
        let time = charge_estimate::QUALIFY_MS;
        assert_eq!(player.sample(time).0, Frame(Color::Green, Color::Off));
        assert_eq!(player.sample(time + 2_000), (OFF, None));
        player.observe_battery_voltage(None, time + 30_000);
        assert_eq!(
            player.sample(time + 30_000),
            (Frame(Color::Green, Color::Off), Some(time + 31_000))
        );
        assert_eq!(player.sample(time + 31_000), (OFF, Some(time + 32_000)));
    }

    #[test]
    fn usb_power_needs_no_host_enumeration_and_repeated_events_keep_blink_phase() {
        let mut player = Player::new();
        player.set_usb_power(true, 100);
        assert_eq!(player.sample(100), (Frame(Color::Green, Color::Off), Some(1100)));
        // USB reset/configure/suspend and BLE events must not restart the blink.
        player.set_usb_power(true, 900);
        assert_eq!(player.sample(1100), (OFF, Some(2100)));
        player.set_usb_power(true, 1600);
        assert_eq!(player.sample(2100).0, Frame(Color::Green, Color::Off));
        player.set_usb_power(false, 2200);
        assert_eq!(player.sample(2200), (OFF, None));
        assert_eq!(player.sample(60_000), (OFF, None));
    }

    #[test]
    fn reported_full_percentage_alone_cannot_complete_and_usb_overrides_low_battery() {
        let mut player = Player::new();
        let mut battery = LowBattery::new();
        player.set_usb_power(true, 0);
        for (time, level) in [(100, 10), (200, 20), (300, 50), (400, 100)] {
            battery.update(Some(level), false);
            player.set_low_battery(battery.is_low(), time);
            assert_eq!(player.sample(time).0, Frame(Color::Green, Color::Off));
        }
        assert_eq!(player.sample(1000), (OFF, Some(2000)));
        assert_eq!(player.sample(2000).0, Frame(Color::Green, Color::Off));
        player.set_usb_power(false, 2500);
        assert_eq!(player.sample(2500), (OFF, None));
    }

    #[test]
    fn local_low_battery_repeats_without_adc_changes_and_stops_on_recovery() {
        let mut player = Player::new();
        let mut battery = LowBattery::new();
        battery.update(Some(20), false);
        player.set_low_battery(battery.is_low(), 0);
        assert_eq!(player.sample(0), (Frame(Color::Red, Color::Off), Some(500)));
        assert_eq!(player.sample(500), (OFF, Some(2000)));
        assert_eq!(player.sample(60_000).0, Frame(Color::Red, Color::Off));
        battery.update(Some(24), false);
        player.set_low_battery(battery.is_low(), 60_100);
        assert_eq!(player.sample(60_100).0, Frame(Color::Red, Color::Off));
        battery.update(Some(25), false);
        player.set_low_battery(battery.is_low(), 60_200);
        assert_eq!(player.sample(60_200), (OFF, None));
        battery.update(Some(22), false);
        player.set_low_battery(battery.is_low(), 60_300);
        assert_eq!(player.sample(60_300), (OFF, None));
    }

    #[test]
    fn low_battery_sleep_has_no_ticker_but_usb_power_remains_visible() {
        let mut player = Player::new();
        player.set_low_battery(true, 0);
        player.set_sleeping(true);
        assert_eq!(player.sample(0), (OFF, None));
        // Plugging into a wall charger need not wake the keyboard to show power.
        player.set_usb_power(true, 100);
        assert_eq!(player.sample(100).0, Frame(Color::Green, Color::Off));
        player.set_usb_power(false, 200);
        assert_eq!(player.sample(200), (OFF, None));
        player.set_sleeping(false);
        assert_eq!(player.sample(200).0, Frame(Color::Red, Color::Off));
    }

    #[test]
    fn charging_led_position_matches_each_half() {
        for second in [false, true] {
            let mut player = Player::new().with_battery_led(second);
            player.set_usb_power(true, 0);
            let green = if second {
                Frame(Color::Off, Color::Green)
            } else {
                Frame(Color::Green, Color::Off)
            };
            let red = if second {
                Frame(Color::Off, Color::Red)
            } else {
                Frame(Color::Red, Color::Off)
            };
            assert_eq!(player.sample(0).0, green);
            player.set_low_battery(true, 100);
            player.set_usb_power(false, 100);
            assert_eq!(player.sample(100).0, red);
        }
    }

    #[test]
    fn power_changes_never_override_pairing_or_extend_its_result() {
        let mut player = Player::new();
        player.pairing(PairingNotice::Open, 0);
        player.set_usb_power(true, 100);
        player.set_low_battery(true, 200);
        assert_eq!(player.sample(200).0, Frame(Color::Blue, Color::Blue));
        assert_eq!(player.sample(500).0, OFF);
        player.pairing(PairingNotice::Success, 1000);
        player.set_usb_power(false, 1100);
        assert_eq!(player.sample(2999).0, Frame(Color::Green, Color::Green));
        assert_eq!(player.sample(3000).0, OFF); // Underlying red's dark phase.
        assert_eq!(player.sample(3100).0, Frame(Color::Red, Color::Off));
        player.set_usb_power(true, 4000);
        player.pairing(PairingNotice::Failure, 4000);
        assert_eq!(player.sample(6000).0, Frame(Color::Amber, Color::Amber));
        assert_eq!(player.sample(6500).0, Frame(Color::Green, Color::Off));
    }

    #[test]
    fn connection_notice_temporarily_owns_lights_then_resumes_power() {
        let mut player = Player::new();
        player.set_usb_power(true, 0);
        player.request(Notice::HostConnected, 100);
        assert_eq!(player.sample(100).0, Frame(Color::Off, Color::Green));
        assert_eq!(player.sample(599).0, Frame(Color::Off, Color::Green));
        assert_eq!(player.sample(600).0, Frame(Color::Green, Color::Off));
    }

    #[test]
    fn delayed_power_timer_returns_a_future_deadline_without_catch_up_loop() {
        let mut player = Player::new();
        player.set_usb_power(true, 0);
        assert_eq!(
            player.sample(3_600_123),
            (Frame(Color::Green, Color::Off), Some(3_601_000))
        );
        assert_eq!(player.sample(3_601_456), (OFF, Some(3_602_000)));
    }

    #[test]
    fn profile_pulses_are_bounded_and_leave_no_idle_deadline() {
        for profile in 0..5 {
            let mut player = Player::new();
            player.request(Notice::Profile(profile), 0);
            for pulse in 0..=u64::from(profile) {
                assert_ne!(player.sample(pulse * 360).0, OFF);
            }
            assert_eq!(player.sample((u64::from(profile) * 2 + 1) * 180), (OFF, None));
            assert_eq!(player.sample(60_000), (OFF, None));
        }
    }

    #[test]
    fn sleep_cancels_running_and_new_indications() {
        let mut player = Player::new();
        player.request(Notice::HostConnected, 0);
        player.set_sleeping(true);
        player.request(Notice::HostConnected, 1);
        assert_eq!(player.sample(2), (OFF, None));
        player.set_sleeping(false);
        assert_eq!(player.sample(3), (OFF, None));
    }

    #[test]
    fn profile_priority_is_not_replaced_by_connection_churn() {
        let mut player = Player::new();
        player.request(Notice::Profile(2), 0);
        player.request(Notice::HostConnected, 10);
        assert_eq!(player.sample(720).0, Frame(Color::Off, Color::Blue));
        assert_eq!(player.sample(900), (OFF, None));
    }

    #[test]
    fn each_half_indicates_only_its_own_battery() {
        let mut right = Player::new();
        let mut left = Player::new().with_battery_led(true);
        left.set_low_battery(true, 0);
        assert_eq!(right.sample(0), (OFF, None));
        assert_eq!(left.sample(0).0, Frame(Color::Off, Color::Red));
        right.set_usb_power(true, 100);
        assert_eq!(right.sample(100).0, Frame(Color::Green, Color::Off));
        assert_eq!(left.sample(100).0, Frame(Color::Off, Color::Red));
    }

    #[test]
    fn waiting_tracks_the_real_pairing_window_instead_of_three_pulses() {
        let mut player = Player::new();
        player.pairing(PairingNotice::Open, 100);
        assert!(player.pairing_is_open());
        assert_eq!(player.sample(100), (Frame(Color::Blue, Color::Blue), Some(600)));
        assert_eq!(player.sample(599).0, Frame(Color::Blue, Color::Blue));
        assert_eq!(player.sample(600), (OFF, Some(1100)));
        assert_eq!(player.sample(59_100).0, Frame(Color::Blue, Color::Blue));
        // The radio's terminal event is authoritative, including a late event.
        assert_eq!(player.sample(60_100).0, Frame(Color::Blue, Color::Blue));
        player.pairing(PairingNotice::Failure, 60_100);
        assert!(!player.pairing_is_open());
        assert_eq!(player.sample(62_600), (OFF, None));
    }

    #[test]
    fn successful_pairing_holds_both_green_for_two_seconds_then_stops() {
        let mut player = Player::new();
        player.pairing(PairingNotice::Open, 0);
        player.pairing(PairingNotice::Success, 1234);
        assert!(!player.pairing_is_open());
        assert_eq!(player.sample(1234), (Frame(Color::Green, Color::Green), Some(3234)));
        assert_eq!(player.sample(3233).0, Frame(Color::Green, Color::Green));
        assert_eq!(player.sample(3234), (OFF, None));
        assert_eq!(player.sample(90_000), (OFF, None));
    }

    #[test]
    fn unsuccessful_pairing_has_exactly_three_amber_pulses_then_stops() {
        let mut player = Player::new();
        // A storage failure can happen before the pairing window opens.
        player.pairing(PairingNotice::Failure, 100);
        for (elapsed, lit) in [
            (0, true),
            (499, true),
            (500, false),
            (999, false),
            (1000, true),
            (1499, true),
            (1500, false),
            (1999, false),
            (2000, true),
            (2499, true),
        ] {
            let expected = if lit { Frame(Color::Amber, Color::Amber) } else { OFF };
            assert_eq!(player.sample(100 + elapsed).0, expected);
        }
        assert_eq!(player.sample(2600), (OFF, None));
        assert_eq!(player.sample(60_000), (OFF, None));
    }

    #[test]
    fn wake_order_and_sleep_broadcast_do_not_drop_explicit_pairing() {
        let mut player = Player::new();
        player.set_sleeping(true);
        player.pairing(PairingNotice::Open, 100);
        player.set_sleeping(false); // Old event ordering: Open before wake.
        assert_eq!(player.sample(100).0, Frame(Color::Blue, Color::Blue));
        player.set_sleeping(true); // A queued sleep event is not a pairing result.
        assert_eq!(player.sample(1100).0, Frame(Color::Blue, Color::Blue));
        player.set_sleeping(false);
        player.pairing(PairingNotice::Success, 1200);
        player.set_sleeping(false);
        assert_eq!(player.sample(1200).0, Frame(Color::Green, Color::Green));
        assert_eq!(player.sample(3200), (OFF, None));
    }

    #[test]
    fn pairing_and_its_result_cannot_be_overwritten_or_followed_by_stale_notices() {
        let mut player = Player::new();
        player.request(Notice::HostConnected, 0);
        player.request(Notice::Profile(1), 1);
        player.pairing(PairingNotice::Open, 2);
        for notice in [
            Notice::HostConnected,
            Notice::Profile(1),
            Notice::SplitConnected,
            Notice::SplitDisconnected,
        ] {
            player.request(notice, 10);
        }
        assert_eq!(player.sample(1002).0, Frame(Color::Blue, Color::Blue));
        player.pairing(PairingNotice::Success, 2000);
        player.request(Notice::SplitConnected, 2001);
        player.request(Notice::HostDisconnected, 2002);
        assert_eq!(player.sample(3999).0, Frame(Color::Green, Color::Green));
        assert_eq!(player.sample(4000), (OFF, None));
        // A genuinely new event works normally after the acknowledgement.
        player.request(Notice::HostDisconnected, 5000);
        assert_eq!(player.sample(5000).0, Frame(Color::Off, Color::Amber));
    }

    #[test]
    fn duplicate_lifecycle_event_does_not_extend_result() {
        let mut player = Player::new();
        player.pairing(PairingNotice::Open, 0);
        player.pairing(PairingNotice::Success, 100);
        player.pairing(PairingNotice::Success, 110);
        assert_eq!(player.sample(2100), (OFF, None));
        player.pairing(PairingNotice::Open, 3000);
        assert_eq!(player.sample(3000).0, Frame(Color::Blue, Color::Blue));
    }

    #[test]
    fn unavailable_and_charging_clear_a_previous_low_battery() {
        let mut battery = LowBattery::new();
        for (level, charging) in [(None, false), (Some(255), false), (Some(5), true)] {
            battery.update(Some(5), false);
            assert!(battery.is_low());
            battery.update(level, charging);
            assert!(!battery.is_low());
        }
    }

    #[test]
    fn low_battery_has_hysteresis() {
        let mut battery = LowBattery::new();
        for (level, low) in [(20, true), (19, true), (22, true), (25, false), (22, false), (20, true)] {
            battery.update(Some(level), false);
            assert_eq!(battery.is_low(), low);
        }
    }

    #[test]
    fn late_timer_does_not_extend_led_or_start_an_idle_ticker() {
        let mut player = Player::new();
        player.request(Notice::SplitDisconnected, 0);
        assert_eq!(player.sample(30_000), (OFF, None));
    }

    #[test]
    fn every_notice_finishes_with_led_off() {
        for notice in [
            Notice::SplitDisconnected,
            Notice::SplitConnected,
            Notice::HostConnected,
            Notice::HostDisconnected,
            Notice::Profile(255),
        ] {
            let mut player = Player::new();
            player.request(notice, 10);
            assert_ne!(player.sample(10).0, OFF);
            assert_eq!(player.sample(3_000), (OFF, None));
        }
    }

    #[test]
    fn ws2812_uses_grb_msb_first_and_low_latch_sample() {
        let words = ws2812_words(Frame(Color::Red, Color::Green));
        assert_eq!(words.len(), 49);
        assert_eq!(words[8 + 4], 0x8000 | 14); // Red 8's bit3, after first G byte.
        assert_eq!(words[24 + 4], 0x8000 | 14); // Second pixel G=8.
        assert_eq!(words.iter().filter(|&&word| word == 0x8000 | 14).count(), 2);
        assert_eq!(words[48], 0x8000); // Low throughout the latch interval.
    }
}
