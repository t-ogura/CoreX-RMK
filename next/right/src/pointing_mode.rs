use rmk::event::{ScrollAxis, Axis, EventSubscriber, LayerChangeEvent, PointingEvent, PointingProcessorEvent};
use rmk::input_device::pointing::{
    CursorConfig, PointingMode, PointingProcessor, PointingProcessorConfig,
    PointingProcessorProcessorEventEnum, ScrollConfig,
};
use rmk::keymap::KeyMap;
use rmk::macros::processor;
use rmk::core_traits::Runnable;
use rmk::processor::Processor;
#[processor(subscribe=[LayerChangeEvent, PointingEvent])]
#[::rmk::macros::runnable_generated]
pub struct PointingModeController<'a, const N: usize> {
    keymap: &'a KeyMap<'a>,
    outputs: [PointingProcessor<'a>; N],
    scrolling: bool,
    last: Option<PointingMode>,
    aml_enabled: bool,
    scales: [crate::paw_wire::Scale; N],
    cursor_gain: i32,
}

impl<const N: usize> Runnable for PointingModeController<'_, N> {
    async fn run(&mut self) -> ! {
        let mut events = Self::subscriber();
        self.refresh().await;
        loop {
            // Every motion event refreshes too, so host edits apply on the next move.
            let event = events.next_event().await;
            self.process(event).await;
        }
    }
}
impl<'a, const N: usize> PointingModeController<'a, N> {
    pub fn new(keymap: &'a KeyMap<'a>) -> Self {
        // Device 255 is RMK's wildcard, not a physical sensor ID.
        assert!(N > 0 && N <= 255);
        // The generated startup restores the stored keymap before this constructor.
        // Apply persisted OFF before the pointing tasks can emit motion.
        let aml_enabled = crate::tuning::aml_enabled(keymap);
        rmk::set_auto_mouse_layer_enabled(aml_enabled);
        log::info!(
            "Vial AML {} (layer 0 setting)",
            if aml_enabled { "ON" } else { "OFF" }
        );
        Self {
            keymap,
            outputs: core::array::from_fn(|device_id| PointingProcessor::new(
                keymap,
                PointingProcessorConfig {
                    device_id: device_id as u8,
                    ..Default::default()
                },
            )),
            scrolling: false,
            last: None,
            aml_enabled,
            scales: core::array::from_fn(|_| Default::default()),
            cursor_gain: 0,
        }
    }
    fn reset_scales(&mut self) {
        for scale in &mut self.scales {
            scale.reset();
        }
    }
    async fn refresh(&mut self) {
        // Read the current layer, including a stored default layer at startup.
        // Layer 3 scrolls even with a higher layer (auto-mouse) stacked on it.
        self.scrolling = self.keymap.is_layer_active(3);
        // The scroll layer is already a pointing mode: keep auto-mouse from
        // stacking its layer on top while layer 3 is held.
        let aml_enabled = crate::tuning::aml_enabled(self.keymap) && !self.scrolling;
        if self.aml_enabled != aml_enabled {
            self.aml_enabled = aml_enabled;
            rmk::set_auto_mouse_layer_enabled(aml_enabled);
            log::info!(
                "Vial AML {} (layer 0 setting)",
                if aml_enabled { "ON" } else { "OFF" }
            );
        }
        let t = crate::tuning::read(self.keymap);
        if self.cursor_gain != t.cursor {
            self.reset_scales();
            self.cursor_gain = t.cursor;
        }
        let (invert_x, invert_y) = crate::tuning::scroll_inversion(self.keymap);
        let mode = if self.scrolling {
            PointingMode::Scroll(ScrollConfig {
                wheel: ScrollAxis { multiplier: 1, divisor: t.scroll, invert: invert_y },
                pan: ScrollAxis { multiplier: 1, divisor: t.scroll, invert: invert_x },
            })
        } else {
            PointingMode::Cursor(CursorConfig::default())
        };
        // Only apply actual changes: repeated mode events would discard scroll fractions.
        if self.last.as_ref() != Some(&mode) {
            self.reset_scales();
            self.last = Some(mode);
            for (device_id, output) in self.outputs.iter_mut().enumerate() {
                output
                    .on_pointing_processor_event(PointingProcessorEvent {
                        device_id: device_id as u8,
                        mode,
                    })
                    .await;
            }
        }
    }
    async fn on_layer_change_event(&mut self, _event: LayerChangeEvent) {
        self.refresh().await;
    }
    async fn on_pointing_event(&mut self, mut event: PointingEvent) {
        let device_id = usize::from(event.device_id);
        if device_id >= N {
            return;
        }
        // All samples arrive as raw sensor counts. Decide both mode and gain
        // here, even when layer changes and motion were queued together.
        self.refresh().await;
        let raw_x = event
            .axes
            .iter()
            .find(|axis| matches!(axis.axis, Axis::X))
            .map_or(0, |axis| axis.value);
        let raw_y = event
            .axes
            .iter()
            .find(|axis| matches!(axis.axis, Axis::Y))
            .map_or(0, |axis| axis.value);
        if !self.scrolling {
            let (x, y) =
                self.scales[device_id]
                    .cursor_with_gain(raw_x, raw_y, self.cursor_gain, self.cursor_gain);
            for axis in &mut event.axes {
                match axis.axis {
                    Axis::X => axis.value = x,
                    Axis::Y => axis.value = y,
                    _ => {}
                }
            }
        }
        // The fraction of a scaled sample below one count stays in `scales`;
        // RMK would send a report for a cursor motion of zero.
        if !self.scrolling && event.axes.iter().all(|axis| axis.value == 0) {
            return;
        }
        self.outputs[device_id]
            .process(PointingProcessorProcessorEventEnum::Pointing(event))
            .await;
    }
}
