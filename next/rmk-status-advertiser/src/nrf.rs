//! nRF helpers for the firmware crate.

/// The nRF52's factory-programmed 64-bit device id (FICR `DEVICEID`), the
/// same source RMK's BLE serial number uses. Hashed into the scanner's
/// `keyboard_id` by [`Collector::new`](crate::Collector::new), so the board
/// keeps its slot on the scanner across reboots and address changes.
pub fn hardware_id() -> [u8; 8] {
    let ficr = embassy_nrf::pac::FICR;
    let mut id = [0u8; 8];
    id[..4].copy_from_slice(&ficr.deviceid(0).read().to_le_bytes());
    id[4..].copy_from_slice(&ficr.deviceid(1).read().to_le_bytes());
    id
}
