pub mod bitbang_spi;
pub mod flex_pin;
/// Driver module containing the common drivers for the keyboard
pub mod gpio;
#[cfg(any(feature = "dfu_ext", feature = "storage"))]
pub mod w25q;
#[cfg(all(feature = "nrf52840", feature = "async_matrix"))]
pub mod nrf_gpiote;
