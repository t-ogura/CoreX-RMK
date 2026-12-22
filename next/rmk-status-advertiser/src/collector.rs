//! The RMK side: gather the keyboard's state from RMK's events and publish
//! it on RMK's beacon at the rate the [`scheduler`](crate::scheduler) says.
//!
//! One [`Collector`] is registered as a polling processor:
//!
//! ```ignore
//! #[rmk_keyboard]
//! mod keyboard {
//!     #[register_processor(poll)]
//!     fn prospector() -> rmk_status_advertiser::Collector {
//!         rmk_status_advertiser::Collector::new(
//!             rmk_status_advertiser::Config { ..Default::default() },
//!             &hardware_id_bytes,
//!         )
//!     }
//! }
//! ```
//!
//! It subscribes to eight RMK events, nine with the `split` feature. Every one needs a subscriber slot in
//! `keyboard.toml`'s `[event.*] subs`, on top of what RMK itself uses;
//! running out panics at startup and the board never enumerates. The
//! example crate's `keyboard.toml` lists the budget that works.
//!
//! `#[register_processor(poll)]` runs [`PollingProcessor::polling_loop`],
//! which this type overrides: the built-in loop ticks at a fixed interval,
//! and the refresh schedule here moves between 15 ms bursts and 30 s idle.

use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Timer};
use rmk::ble::beacon::{BEACON, BeaconFrame};
#[cfg(feature = "split")]
use rmk::event::PeripheralBatteryEvent;
use rmk::event::{
    BatteryStatusEvent, ChargingStateEvent, ConnectionStatusChangeEvent, EventSubscriber,
    KeyboardEvent, LayerChangeEvent, ModifierEvent, SleepStateEvent,
};
use rmk::macros::processor;
use rmk::core_traits::Runnable;
use rmk::processor::Processor;
use rmk::types::battery::BatteryStatus;
use rmk::types::ble::BleState;
use rmk::types::connection::{ConnectionStatus, UsbState};

use crate::protocol::{self, Batteries, BatteryLayout, DeviceRole, Status, Version, status_flag};
use crate::scheduler::{Links, Rate, Scheduler, Timing};
use crate::wpm::{Wpm, WpmConfig};

/// Advertising intervals of the beacon's own advertisement.
///
/// ZMK's sender advertises at 100 ms whatever the keyboard is doing, which on
/// an nRF52840 costs about as much as the rest of an idle keyboard. Only a
/// change the user is looking at -- a layer, a modifier, the host -- needs to
/// reach the scanner at once, and those are the bursts; battery and WPM can
/// take a second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdvInterval {
    /// While a burst repeats a change. 20 ms is the legacy advertising minimum.
    pub burst: Duration,
    /// The rest of the time, typing or not.
    pub steady: Duration,
}

impl AdvInterval {
    pub const DEFAULT: AdvInterval = AdvInterval {
        burst: Duration::from_millis(20),
        steady: Duration::from_millis(1000),
    };

    fn for_rate(&self, rate: Rate) -> Duration {
        match rate {
            Rate::Burst => self.burst,
            Rate::Active | Rate::Idle => self.steady,
        }
    }
}

impl Default for AdvInterval {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What the keyboard author decides.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Shown on the scanner's version screen. Defaults to 2.2.3-dev.
    pub version: Version,
    /// `PROSPECTOR_CHANNEL`: 0 reaches every scanner.
    pub channel: u8,
    /// Standalone keyboard or split central. (Split peripherals do not
    /// advertise; the central speaks for the whole keyboard.)
    pub device_role: DeviceRole,
    /// Which battery goes into which arc on the scanner.
    pub battery_layout: BatteryLayout,
    /// Names for the four-character layer field, by layer index. Layers past
    /// the end show as `L<n>`.
    pub layer_names: &'static [&'static str],
    pub timing: Timing,
    /// Advertising intervals when the beacon advertises by itself.
    pub own_adv_interval: AdvInterval,
    /// The typing-speed estimate (window, fade, reset).
    pub wpm: WpmConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: Version::DEFAULT,
            channel: 0,
            device_role: DeviceRole::Standalone,
            battery_layout: BatteryLayout::new(protocol::CentralSide::Right),
            layer_names: &[],
            timing: Timing::ZMK_DEFAULT,
            own_adv_interval: AdvInterval::DEFAULT,
            wpm: WpmConfig::ZMK_DEFAULT,
        }
    }
}

// The subscribe list is static, and `PeripheralBatteryEvent` only exists in
// split builds, hence the two spellings.
#[cfg_attr(feature = "split", processor(subscribe = [
    BatteryStatusEvent,
    ChargingStateEvent,
    ConnectionStatusChangeEvent,
    KeyboardEvent,
    ModifierEvent,
    LayerChangeEvent,
    SleepStateEvent,
    PeripheralBatteryEvent,
]))]
#[cfg_attr(not(feature = "split"), processor(subscribe = [
    BatteryStatusEvent,
    ChargingStateEvent,
    ConnectionStatusChangeEvent,
    KeyboardEvent,
    ModifierEvent,
    LayerChangeEvent,
    SleepStateEvent,
]))]
#[::rmk::macros::runnable_generated]
pub struct Collector {
    config: Config,
    scheduler: Scheduler,
    next_refresh: Instant,
    /// Set by an event handler that wants the frame out now rather than at
    /// `next_refresh`.
    refresh_now: bool,
    keyboard_id: [u8; 4],

    batteries: Batteries,
    charging: bool,
    connection: ConnectionStatus,
    layer: u8,
    /// Already folded left/right, as the wire wants it.
    modifiers: u8,
    wpm: Wpm,
    sleeping: bool,
}

impl Collector {
    /// `hardware_id` is anything stable and unique to the board — on nRF the
    /// FICR DEVICEID bytes — hashed into the scanner's `keyboard_id`.
    pub fn new(config: Config, hardware_id: &[u8]) -> Self {
        let now = Instant::now();
        Self {
            config,
            scheduler: Scheduler::new(config.timing, now.as_millis()),
            // ZMK waits a second after boot for the BLE stack; the beacon
            // task buffers the first frame anyway, so a short delay is enough.
            next_refresh: now + Duration::from_millis(500),
            refresh_now: false,
            keyboard_id: protocol::keyboard_id(hardware_id),
            batteries: Batteries::default(),
            charging: false,
            connection: ConnectionStatus::new(),
            layer: 0,
            modifiers: 0,
            wpm: Wpm::new(config.wpm),
            sleeping: false,
        }
    }

    fn links(&self) -> Links {
        Links {
            ble_connected: self.connection.selected_profile().state == BleState::Connected,
            usb_hid_ready: self.connection.usb == UsbState::Configured,
        }
    }

    fn status(&self, wpm: u8) -> Status {
        // ZMK: a standalone keyboard's own battery is `battery_level`; the
        // CENTRAL_SIDE arrangement only applies to a split central.
        let (battery_level, peripheral_battery) = match self.config.device_role {
            DeviceRole::Standalone => (self.batteries.own.unwrap_or(0).min(100), [0; 3]),
            DeviceRole::Central | DeviceRole::Peripheral => {
                self.config.battery_layout.arrange(&self.batteries)
            }
        };
        let links = self.links();

        let mut flags = 0;
        if self.charging {
            flags |= status_flag::CHARGING;
        }
        // ZMK's USB_CONNECTED is "VBUS present": any USB state past Disabled.
        if self.connection.usb != UsbState::Disabled {
            flags |= status_flag::USB_CONNECTED;
        }
        if links.usb_hid_ready {
            flags |= status_flag::USB_HID_READY;
        }
        if links.ble_connected {
            // RMK has no public bond query; a connected host on a profile is
            // bonded in practice (RMK disconnects anything else).
            flags |= status_flag::BLE_CONNECTED | status_flag::BLE_BONDED;
        }

        let layer_name = self.config.layer_names.get(self.layer as usize).copied();

        Status {
            version: self.config.version,
            battery_level,
            active_layer: self.layer,
            profile: self.connection.selected,
            connection_count: 1 + links.usb_hid_ready as u8,
            status_flags: flags,
            device_role: self.config.device_role,
            device_index: 0,
            peripheral_battery,
            layer_name: protocol::layer_name(layer_name, self.layer),
            keyboard_id: self.keyboard_id,
            modifier_flags: self.modifiers,
            wpm,
            channel: self.config.channel,
        }
    }

    /// Put the current state on the air and book the next refresh.
    fn refresh(&mut self) {
        let now = Instant::now();
        self.refresh_now = false;
        let plan = self.scheduler.refresh(now.as_millis(), self.links());
        let wpm = self.wpm.value(now.as_millis());
        // While the WPM fades after typing stops, refresh once a second so
        // the scanner sees it go down rather than jump to zero at the idle
        // refresh 30 s later.
        let next_in_ms = if self.wpm.is_fading() {
            plan.next_in_ms.min(1000)
        } else {
            plan.next_in_ms
        };
        self.next_refresh = now + Duration::from_millis(next_in_ms as u64);
        if self.sleeping {
            return;
        }
        BEACON.publish(BeaconFrame::new(
            &self.status(wpm).encode(),
            self.config.own_adv_interval.for_rate(plan.rate),
        ));
    }

    async fn on_battery_status_event(&mut self, event: BatteryStatusEvent) {
        self.batteries.own = match event.0 {
            BatteryStatus::Available { level, .. } => level,
            BatteryStatus::Unavailable => None,
        };
    }

    async fn on_charging_state_event(&mut self, event: ChargingStateEvent) {
        self.charging = event.charging;
    }

    async fn on_connection_status_change_event(&mut self, event: ConnectionStatusChangeEvent) {
        let before = core::mem::replace(&mut self.connection, event.0);
        // Profile and connection changes are what the scanner's connection
        // widget shows; ZMK bursts them so it updates at once.
        if before.selected != self.connection.selected
            || (before.selected_profile().state == BleState::Connected)
                != (self.connection.selected_profile().state == BleState::Connected)
            || (before.usb == UsbState::Configured) != (self.connection.usb == UsbState::Configured)
        {
            self.scheduler.request_burst();
            self.refresh_now = true;
        }
    }

    async fn on_keyboard_event(&mut self, event: KeyboardEvent) {
        if !event.pressed {
            return;
        }
        let now_ms = Instant::now().as_millis();
        self.wpm.key_pressed(now_ms);
        if self.scheduler.key_pressed(now_ms) {
            // Idle → active: refresh now instead of waiting out the idle interval.
            self.refresh_now = true;
        }
    }

    async fn on_modifier_event(&mut self, event: ModifierEvent) {
        let folded = protocol::fold_modifiers(event.modifier.into_bits());
        if folded != self.modifiers {
            self.modifiers = folded;
            self.scheduler.request_burst();
            self.refresh_now = true;
        }
    }

    async fn on_layer_change_event(&mut self, event: LayerChangeEvent) {
        self.layer = event.0;
        self.scheduler.request_burst();
        self.refresh_now = true;
    }

    async fn on_sleep_state_event(&mut self, event: SleepStateEvent) {
        self.sleeping = event.0;
        if self.sleeping {
            BEACON.stop();
        } else {
            // ZMK restarts half a second after waking, once the radio settles.
            self.next_refresh = Instant::now() + Duration::from_millis(500);
        }
    }

    #[cfg(feature = "split")]
    async fn on_peripheral_battery_event(&mut self, event: PeripheralBatteryEvent) {
        if let Some(slot) = self.batteries.peripherals.get_mut(event.id) {
            *slot = match event.state.0 {
                BatteryStatus::Available { level, .. } => level,
                BatteryStatus::Unavailable => None,
            };
            self.refresh_now = true;
        }
    }
}

impl Runnable for Collector {
    async fn run(&mut self) -> ! {
        let mut sub = Self::subscriber();
        loop {
            match select(Timer::at(self.next_refresh), sub.next_event()).await {
                Either::First(()) => self.refresh(),
                Either::Second(event) => {
                    self.process(event).await;
                    if self.refresh_now {
                        self.refresh();
                    }
                }
            }
        }
    }
}
