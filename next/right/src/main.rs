#![no_std]
#![no_main]
//! CoreX right rev1.1 (Minew MS88SF3): encoder FPC on PORT1, PAW3222 on PORT2.
mod encoder_fpc;
mod paw3222;
mod paw3222_schedule;
mod paw_wire;
mod pointing_mode;
mod prospector;
#[path = "../../shared/hfxo.rs"]
mod hfxo;
#[path = "../../shared/status_led.rs"]
mod status_led;
mod tuning;
mod tuning_values;
use rmk::macros::rmk_central;

#[rmk_central]
mod keyboard {
    // Encoder push switch and PAW3222 motion.
    async_gpio_pins!(P0_04, P0_07);

    #[register_processor]
    fn status_leds() -> crate::status_led::StatusLeds<'static> {
        use embassy_nrf::gpio::{Level, Output, OutputDrive};
        #[cfg(not(feature = "raytac-r-a14"))]
        let lights = crate::status_led::Lights::Right {
            first: Output::new(p.P0_07, Level::Low, OutputDrive::Standard),
            second: Output::new(p.P1_09, Level::Low, OutputDrive::Standard),
        };
        #[cfg(feature = "raytac-r-a14")]
        let lights = crate::status_led::Lights::Raytac {
            first: [
                #[cfg(not(feature = "minew-r-rev1_1"))]
                Output::new(p.P0_16, Level::High, OutputDrive::Standard),
                #[cfg(feature = "minew-r-rev1_1")]
                Output::new(p.P0_02, Level::High, OutputDrive::Standard),
                Output::new(p.P0_19, Level::High, OutputDrive::Standard),
                #[cfg(not(feature = "minew-r-rev1_1"))]
                Output::new(p.P0_25, Level::High, OutputDrive::Standard),
                #[cfg(feature = "minew-r-rev1_1")]
                Output::new(p.P0_22, Level::High, OutputDrive::Standard),
            ],
            second: [
                Output::new(p.P0_20, Level::High, OutputDrive::Standard),
                Output::new(p.P0_11, Level::High, OutputDrive::Standard),
                Output::new(p.P0_23, Level::High, OutputDrive::Standard),
            ],
        };
        crate::status_led::StatusLeds::new(lights, true).with_keymap(&keymap)
    }
    #[register_processor]
    async fn paw() -> crate::paw3222::PawSensors<'static> {
        use embassy_nrf::gpio::{Flex, Input, Level, Output, OutputDrive, Pull};
        // Q3 drives Q2 to enable VSENSE. R7/R8 and C10 need 350 ms to settle
        // before the generated battery ADC task takes its first sample.
        #[cfg(not(feature = "raytac-r-a14"))]
        let battery_enable = Output::new(p.P0_31, Level::High, OutputDrive::Standard);
        #[cfg(feature = "raytac-r-a14")]
        let battery_enable = Output::new(p.P1_10, Level::High, OutputDrive::Standard);
        embassy_time::Timer::after_millis(350).await;
        #[cfg(not(feature = "raytac-r-a14"))]
        let (wire, motion, chip_select_or_aux, spare_reset) = (
            crate::paw3222::GpioWire {
                sck: Output::new(p.P1_02, Level::High, OutputDrive::Standard),
                sdio: Flex::new(p.P1_06),
            },
            Input::new(p.P1_04, Pull::Up),
            Flex::new(p.P1_01),
            Some(Input::new(p.P0_21, Pull::Up)),
        );
        #[cfg(feature = "raytac-r-a14")]
        let (wire, motion, chip_select_or_aux, spare_reset) = (
            crate::paw3222::GpioWire {
                sck: Output::new(p.P0_05, Level::High, OutputDrive::Standard),
                #[cfg(not(feature = "minew-r-rev1_1"))]
                sdio: Flex::new(p.P1_08),
                #[cfg(feature = "minew-r-rev1_1")]
                sdio: Flex::new(p.P0_08),
            },
            Input::new_async(p.P0_07, Irqs, Pull::Up),
            // FPC pin 1 is NCS on the current PAW sensor carrier.
            Flex::new(p.P0_26),
            None,
        );
        let primary = crate::paw3222::Paw3222::new(
            &keymap,
            0,
            wire,
            motion,
            chip_select_or_aux,
            Some(battery_enable),
            spare_reset,
        );
        #[cfg(feature = "encoder-fpc-port1")]
        {
            // The encoder feet can touch their original pads. Leave A, B and COL6 floating.
            drop(Flex::new(p.P0_24));
            #[cfg(not(feature = "minew-r-rev1_1"))]
            {
                drop(Flex::new(p.P0_22));
                drop(Flex::new(p.P1_02));
            }
            #[cfg(feature = "minew-r-rev1_1")]
            {
                drop(Flex::new(p.P0_25));
                drop(Flex::new(p.P1_00));
            }
            // Ground S2 (the anode side of D106), so row scans cannot pull S1 low.
            let common = Output::new(p.P0_06, Level::Low, OutputDrive::Standard0Disconnect1);
            let switch = Input::new_async(p.P0_04, Irqs, Pull::Up);
            spawner.spawn(crate::encoder_fpc::read_switch(switch, common).unwrap());
        }
        #[cfg(all(feature = "raytac-r-a14", not(feature = "encoder-fpc-port1")))]
        let secondary = Some(crate::paw3222::Paw3222::new(
            &keymap,
            1,
            crate::paw3222::GpioWire {
                #[cfg(not(feature = "minew-r-rev1_1"))]
                sck: Output::new(p.P0_08, Level::High, OutputDrive::Standard),
                #[cfg(feature = "minew-r-rev1_1")]
                sck: Output::new(p.P1_08, Level::High, OutputDrive::Standard),
                sdio: Flex::new(p.P0_04),
            },
            Input::new(p.P0_06, Pull::Up),
            Flex::new(p.P1_09),
            None,
            None,
        ));
        #[cfg(any(not(feature = "raytac-r-a14"), feature = "encoder-fpc-port1"))]
        let secondary = None;
        spawner.spawn(crate::prospector::run().unwrap());
        crate::paw3222::PawSensors::new(primary, secondary)
    }
    #[register_processor]
    fn pointing_mode()
    -> crate::pointing_mode::PointingModeController<'static, { crate::paw3222::SENSOR_COUNT }> {
        crate::pointing_mode::PointingModeController::<{ crate::paw3222::SENSOR_COUNT }>::new(
            &keymap,
        )
    }
}
