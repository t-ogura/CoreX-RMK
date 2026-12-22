use embassy_nrf::gpio::{Input, Output};
use embassy_time::{Duration, with_timeout};
use rmk::event::{KeyboardEvent, publish_event_async};

#[embassy_executor::task]
pub async fn read_switch(mut pin: Input<'static, embassy_nrf::mode::Async>, _common: Output<'static>) {
    let debounce = Duration::from_millis(5);
    let mut pressed = false;
    loop {
        let stable = if pressed {
            pin.wait_for_high().await;
            with_timeout(debounce, pin.wait_for_low()).await.is_err()
        } else {
            pin.wait_for_low().await;
            with_timeout(debounce, pin.wait_for_high()).await.is_err()
        };
        if stable {
            pressed = !pressed;
            publish_event_async(KeyboardEvent::key(2, 6, pressed)).await;
        }
    }
}
