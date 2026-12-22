//! Prospector status advertisement: layer, modifiers, both batteries, WPM and
//! the host link, broadcast for a scanner to display.
//!
//! Spawned as a task because `#[register_processor]` copies the function body
//! and ignores a `#[cfg]` on the function; a statement inside a body keeps it.

use rmk::core_traits::Runnable;
use rmk_status_advertiser::protocol::{BatteryLayout, CentralSide, DeviceRole};
use rmk_status_advertiser::{Collector, Config};

#[embassy_executor::task]
pub async fn run() {
    let mut collector = Collector::new(
        Config {
            device_role: DeviceRole::Central,
            // This right half is the central; peripheral 0 is the left half.
            battery_layout: BatteryLayout::new(CentralSide::Right),
            // By layer index; the scanner shows the first four characters.
            // Matches the author's keymap: auto-mouse moved to layer 4
            // (keyboard-minew-encoder.toml), CoreX's Bluetooth layer to 7.
            layer_names: &["BASE", "NUM", "FN", "SCRL", "MOUS"],
            ..Config::default()
        },
        &rmk_status_advertiser::nrf::hardware_id(),
    );
    collector.run().await
}
