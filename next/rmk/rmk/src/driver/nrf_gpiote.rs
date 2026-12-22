//! Keeps the nRF52 PORT event alive.
//!
//! In latched-detect mode the PORT event fires only when a port's `LATCH` goes from all
//! clear to something set. embassy-nrf services one pin per handler, each clearing the
//! event and then its own bit, so a pin that latches in between can be left set with its
//! event already cleared. From then on no pin of the port raises an interrupt: keys and
//! encoders stay dead until a reset, while everything timer-driven keeps working.
//!
//! [`LatchGuard`] is bound last on the GPIOTE interrupt and never lets it end that way.

use core::sync::atomic::{AtomicU32, Ordering};

use embassy_nrf::interrupt::typelevel::{GPIOTE, Handler, Interrupt};
use embassy_nrf::pac::gpio::vals::Sense;
use embassy_nrf::pac::{self};

static LEFT_LATCHED: AtomicU32 = AtomicU32::new(0);

/// Bind after every pin handler: `GPIOTE => gpio::InterruptHandler<P0_11>, ..., LatchGuard;`
pub struct LatchGuard;

impl Handler<GPIOTE> for LatchGuard {
    unsafe fn on_interrupt() {
        // The event clears above are buffered writes; read back so that they cannot land
        // on an event raised from here on.
        let _ = pac::GPIOTE.events_port(0).read();
        for port in [pac::P0, pac::P1] {
            let mut bits = port.latch().read().0;
            while bits != 0 {
                let pin = bits.trailing_zeros();
                bits &= bits - 1;
                LEFT_LATCHED.fetch_add(1, Ordering::Relaxed);
                if port.pin_cnf(pin as usize).read().sense() == Sense::Disabled {
                    // Nobody waits for this pin; the bit would only block the others.
                    port.latch().write(|w| w.0 = 1 << pin);
                } else {
                    // A waiting pin latched after its handler ran: run them all again.
                    GPIOTE::pend();
                }
            }
        }
    }
}

/// Bits [`LatchGuard`] found still latched since the last call.
pub(crate) fn take_left_latched() -> u32 {
    LEFT_LATCHED.swap(0, Ordering::Relaxed)
}
