//! Board status lights. Explicit split pairing blinks for its actual window;
//! other connection indications are brief. USB power blinks green and local
//! low battery blinks red, as on Cornix. Stable near-full battery voltage gives
//! a display-only green acknowledgement, then turns the battery LED off.
//! At rest on battery, this task waits
//! only for an event and the stock left's RGB supply is cut off.

#[path = "status_led_logic.rs"]
mod logic;

use embassy_nrf::gpio::{Level, Output};
use embassy_nrf::pwm::{SequenceConfig, SequencePwm, SingleSequenceMode, SingleSequencer};
use embassy_time::{Duration, Instant, Timer};
use rmk::embassy_futures::select::{Either, select};
use rmk::keymap::KeyMap;
use rmk::types::action::{Action, KeyAction};
use rmk::event::{
    BatteryAdcEvent, BatteryStatusEvent, CentralConnectedEvent, ConnectionStatusChangeEvent, EventSubscriber,
    PeripheralConnectedEvent, SleepStateEvent, LayerChangeEvent, LedIndicatorEvent,
};
use rmk::macros::processor;
use rmk::core_traits::Runnable;
use rmk::processor::Processor;
use rmk::types::battery::{BatteryStatus, ChargeState};
use rmk::types::connection::ConnectionType;

use logic::{Color, Frame, LowBattery, Notice, OFF, Player};

pub enum Lights {
    /// A13 D21/P0.07 and D22/P1.09 have GND cathodes: HIGH is on.
    Right {
        first: Output<'static>,
        second: Output<'static>,
    },
    /// Raytac boards: common-anode RGB, ordered R/G/B; LOW is on.
    Raytac {
        first: [Output<'static>; 3],
        second: [Output<'static>; 3],
    },
    /// Stock Cornix left: active-HIGH P0.13 supply; two GRB WS2812 on P0.24.
    Left {
        power: Output<'static>,
        pwm: SequencePwm<'static>,
    },
}

impl Lights {
    async fn set(&mut self, frame: Frame) {
        match self {
            Self::Right { first, second } => {
                first.set_level(if frame.0 == Color::Off { Level::Low } else { Level::High });
                second.set_level(if frame.1 == Color::Off { Level::Low } else { Level::High });
            }
            Self::Raytac { first, second } => {
                for (pins, color) in [(first, frame.0), (second, frame.1)] {
                    let on = match color {
                        Color::Off => [false, false, false],
                        Color::Red => [true, false, false],
                        Color::Green => [false, true, false],
                        Color::Blue => [false, false, true],
                        Color::Amber => [true, true, false],
                        Color::Cyan => [false, true, true],
                        Color::Magenta => [true, false, true],
                        Color::White => [true, true, true],
                    };
                    for (pin, on) in pins.iter_mut().zip(on) {
                        pin.set_level(if on { Level::Low } else { Level::High });
                    }
                }
            }
            Self::Left { power, pwm } => {
                if frame == OFF {
                    // PWM is already stopped with the final zero-duty sample;
                    // keeping DIN LOW avoids feeding the unpowered RGB rail.
                    power.set_low();
                    return;
                }
                power.set_high();
                // Matches the stock Cornix ext-power startup delay.
                Timer::after_millis(50).await;
                let words = logic::ws2812_words(frame);
                let mut config = SequenceConfig::default();
                config.end_delay = 240; // 300 us latch low, after the 49th sample.
                let sequence = SingleSequencer::new(pwm, &words, config);
                if sequence.start(SingleSequenceMode::Times(1)).is_err() {
                    power.set_low();
                    log::warn!("Status RGB: PWM sequence rejected");
                    return;
                }
                // DMA clocks the 24-bit pixels; interrupts never affect bit
                // timing. Retain the RAM words until the bounded frame is over.
                Timer::after_millis(2).await;
                sequence.stop();
            }
        }
    }
}

#[processor(subscribe = [
    ConnectionStatusChangeEvent, PeripheralConnectedEvent, CentralConnectedEvent,
    BatteryAdcEvent, BatteryStatusEvent, SleepStateEvent, LayerChangeEvent, LedIndicatorEvent
])]
#[::rmk::macros::runnable_generated]
pub struct StatusLeds<'a> {
    keymap: Option<&'a KeyMap<'a>>,
    lights: Lights,
    // Keep the left Raytac battery divider enabled while ADC sampling runs.
    _battery_enable: Option<Output<'static>>,
    player: Player,
    frame: Frame,
    central: bool,
    profile: Option<u8>,
    active_host: Option<ConnectionType>,
    caps_lock: bool,
    split_connected: Option<bool>,
    local_battery: LowBattery,
    battery_divider: (u32, u32),
}

fn now_ms() -> u64 {
    Instant::now().as_millis()
}

fn battery_measurement(status: BatteryStatus) -> (Option<u8>, bool) {
    match status {
        BatteryStatus::Available { level, charge_state } => (level, charge_state == ChargeState::Charging),
        BatteryStatus::Unavailable => (None, false),
    }
}

impl<'a> StatusLeds<'a> {
    pub fn new(lights: Lights, central: bool) -> Self {
        Self {
            lights,
            keymap: None,
            _battery_enable: None,
            central,
            player: Player::new().with_battery_led(!central),
            frame: OFF,
            profile: None,
            active_host: None,
            caps_lock: false,
            split_connected: None,
            local_battery: LowBattery::new(),
            battery_divider: (2000, 3000),
        }
    }

    pub fn with_keymap(mut self, keymap: &'a KeyMap<'a>) -> Self {
        self.keymap=Some(keymap);
        self.player.custom=Some(logic::custom::Custom::new());
        self
    }

    fn refresh_custom(&mut self) {
        if let (Some(keymap),Some(custom))=(self.keymap,&mut self.player.custom) {
            let ids=logic::custom::CELLS.map(|(layer,row,col)| match keymap.action_at_pos(layer,row,col) {
                KeyAction::Single(Action::User(id))=>Some(id), _=>None,
            });
            custom.refresh(logic::custom::Settings::decode(ids),keymap.active_layer(),
                self.caps_lock,now_ms());
        }
    }
    async fn on_layer_change_event(&mut self, _event: LayerChangeEvent) {}
    async fn on_led_indicator_event(&mut self, event: LedIndicatorEvent) {
        self.caps_lock = event.0.caps_lock();
    }

    pub fn with_battery_enable(mut self, enable: Output<'static>) -> Self {
        self._battery_enable = Some(enable);
        self
    }

    pub fn with_battery_divider(mut self, measured: u32, total: u32) -> Self {
        self.battery_divider = (measured, total);
        self
    }

    fn notice(&mut self, notice: Notice) {
        self.player.request(notice, now_ms());
    }

    fn split_changed(&mut self, connected: bool) {
        if self.split_connected != Some(connected) {
            self.split_connected = Some(connected);
            self.notice(if connected {
                Notice::SplitConnected
            } else {
                Notice::SplitDisconnected
            });
        }
    }

    async fn on_connection_status_change_event(&mut self, event: ConnectionStatusChangeEvent) {
        if !self.central {
            return; // The left's USB connector is not a host keyboard endpoint.
        }
        let next_profile = event.0.selected;
        let next_host = event.0.decide_active();
        if self.profile.is_some_and(|old| old != next_profile) {
            self.notice(Notice::Profile(next_profile));
        } else if next_host != self.active_host {
            self.notice(if next_host.is_some() {
                Notice::HostConnected
            } else {
                Notice::HostDisconnected
            });
        }
        self.profile = Some(next_profile);
        self.active_host = next_host;
    }

    async fn on_peripheral_connected_event(&mut self, event: PeripheralConnectedEvent) {
        if self.central && event.id == 0 {
            self.split_changed(event.connected);
        }
    }

    async fn on_central_connected_event(&mut self, event: CentralConnectedEvent) {
        if !self.central {
            self.split_changed(event.connected);
        }
    }

    async fn on_battery_adc_event(&mut self, event: BatteryAdcEvent) {
        let time = now_ms();
        // Refresh VBUS here too: an ADC event can precede a queued USB event.
        self.player
            .set_usb_power(embassy_nrf::pac::POWER.usbregstatus().read().vbusdetect(), time);
        let (measured, total) = self.battery_divider;
        self.player
            .observe_battery_voltage(logic::battery_mv(event.0, measured, total), time);
    }

    async fn on_battery_status_event(&mut self, event: BatteryStatusEvent) {
        let (level, charging) = battery_measurement(event.0);
        // Keep the hysteresis up to date during sleep too, so wake does not
        // depend on another ADC percentage change. USB power suppresses the
        // red indication without falsifying the battery/charger's state.
        self.local_battery.update(level, charging);
        self.player.set_low_battery(self.local_battery.is_low(), now_ms());
    }

    async fn on_sleep_state_event(&mut self, event: SleepStateEvent) {
        self.player.set_sleeping(event.0);
    }

}

impl Runnable for StatusLeds<'_> {
    async fn run(&mut self) -> ! {
        let mut events = Self::subscriber();
        log::info!(
            "CoreX {} v{} status LEDs ready",
            if self.central { "Right" } else { "Left" },
            env!("CARGO_PKG_VERSION")
        );
        self.notice(Notice::SplitDisconnected);
        loop {
            // Read only: the USB driver owns POWER interrupts and wakes this
            // task through ConnectionStatusChangeEvent on attach/removal, on
            // both halves (including the left's logging-only USB interface).
            // Reading live VBUS also handles plugged-in boot and queued events,
            // without adding a timer in battery idle/sleep. It works without
            // enumeration and stays true during host suspend. Do not publish a
            // ChargingStateEvent: STAT is not wired to this MCU, and pretending
            // to charge would also freeze RMK's ADC-based battery updates.
            self.player
                .set_usb_power(embassy_nrf::pac::POWER.usbregstatus().read().vbusdetect(), now_ms());
            self.refresh_custom();
            let (frame, deadline) = self.player.sample(now_ms());
            if frame != self.frame {
                self.lights.set(frame).await;
                self.frame = frame;
            }
            match select(events.next_event(), async {
                if let Some(deadline) = deadline {
                    Timer::at(Instant::from_millis(deadline)).await;
                } else {
                    core::future::pending::<()>().await;
                }
            })
            .await
            {
                Either::First(event) => self.process(event).await,
                Either::Second(()) => {}
            }
        }
    }
}
