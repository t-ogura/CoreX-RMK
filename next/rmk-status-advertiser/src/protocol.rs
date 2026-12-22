//! The Prospector status advertisement, byte for byte.
//!
//! Wire format is owned by the ZMK side (`prospector-zmk-module`,
//! `include/zmk/status_advertisement.h`, v2.2.3) and is frozen here: the
//! scanners parse exactly this, and they are not going to change for us.
//! Every constant below has the ZMK name it mirrors in its doc comment, so a
//! diff against that header is a line-by-line affair.
//!
//! The payload is 26 bytes of manufacturer-specific data. As a legacy AD
//! structure that is `[27, 0xFF, payload]` = 28 bytes, which with the 3-byte
//! Flags structure fills a 31-byte legacy advertisement exactly.

/// Bytes in the manufacturer-specific payload (`sizeof(struct zmk_status_adv_data)`).
pub const PAYLOAD_LEN: usize = 26;
/// Bytes in the AD structure carrying it: length, type, payload.
pub const AD_STRUCTURE_LEN: usize = PAYLOAD_LEN + 2;
/// `manufacturer_id`: Bluetooth company identifier 0xFFFF, "reserved".
pub const MANUFACTURER_ID: [u8; 2] = [0xFF, 0xFF];
/// `service_uuid`: Prospector's private tag, `ZMK_STATUS_ADV_SERVICE_UUID`.
pub const SERVICE_UUID: [u8; 2] = [0xAB, 0xCD];
/// AD type for manufacturer-specific data.
pub const AD_TYPE_MANUFACTURER_DATA: u8 = 0xFF;

/// `ZMK_STATUS_FLAG_*`, the `status_flags` bit field.
pub mod status_flag {
    pub const CAPS_WORD: u8 = 1 << 0;
    pub const CHARGING: u8 = 1 << 1;
    pub const USB_CONNECTED: u8 = 1 << 2;
    pub const USB_HID_READY: u8 = 1 << 3;
    pub const BLE_CONNECTED: u8 = 1 << 4;
    pub const BLE_BONDED: u8 = 1 << 5;
}

/// `ZMK_MOD_FLAG_*`, the `modifier_flags` bit field. Same bit order as the
/// HID modifier byte.
pub mod modifier_flag {
    pub const LCTL: u8 = 1 << 0;
    pub const LSFT: u8 = 1 << 1;
    pub const LALT: u8 = 1 << 2;
    pub const LGUI: u8 = 1 << 3;
    pub const RCTL: u8 = 1 << 4;
    pub const RSFT: u8 = 1 << 5;
    pub const RALT: u8 = 1 << 6;
    pub const RGUI: u8 = 1 << 7;
}

/// `ZMK_DEVICE_ROLE_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DeviceRole {
    Standalone = 0,
    Central = 1,
    Peripheral = 2,
}

/// The module version the scanner shows as `KB: <name> v<major>.<minor>.<patch>[-dev]`.
///
/// Encoded across two bytes: `version = major << 4 | minor`, and the top of
/// `profile_slot` = `dev << 6 | patch << 3` (`PROSPECTOR_ENCODE_VERSION`,
/// `PROSPECTOR_ENCODE_PROFILE_SLOT`). A scanner older than 2.2 ignores the
/// upper bits of `profile_slot`, which is why they had to be zero for the
/// release builds that predate this encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    /// 0..=15
    pub major: u8,
    /// 0..=15
    pub minor: u8,
    /// 0..=7
    pub patch: u8,
    pub dev: bool,
}

impl Version {
    /// The line the scanners know: 2.2.x, flagged `-dev` so an RMK sender
    /// is distinguishable from the ZMK module on the scanner's version screen.
    pub const DEFAULT: Version = Version {
        major: 2,
        minor: 2,
        patch: 3,
        dev: true,
    };

    /// `PROSPECTOR_ENCODE_VERSION()`.
    pub const fn version_byte(&self) -> u8 {
        (self.major & 0x0F) << 4 | (self.minor & 0x0F)
    }

    /// `PROSPECTOR_ENCODE_PROFILE_SLOT(profile)`.
    pub const fn profile_slot_byte(&self, profile: u8) -> u8 {
        ((self.dev as u8) << 6) | ((self.patch & 0x07) << 3) | (profile & 0x07)
    }
}

/// Which physical side the split central sits on; decides which battery goes
/// into which arc on the scanner (`ZMK_STATUS_ADV_CENTRAL_SIDE`).
///
/// The scanner draws `battery_level` as the **left** arc and
/// `peripheral_battery[0]` as the **right** arc, whatever the sender's role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CentralSide {
    /// The central is the right half (ZMK's default): its own battery goes to
    /// the right arc, the peripheral half's to the left.
    #[default]
    Right,
    /// The central is the left half.
    Left,
    /// The central is neither half (a trackball unit, say): both halves are
    /// peripherals, and the central's own battery shows in the Aux1 slot.
    Aux,
}

/// Battery levels as the split reports them, before the scanner's left/right
/// convention is applied. `None` = not available, which the wire encodes as 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Batteries {
    /// This device's own battery.
    pub own: Option<u8>,
    /// Split peripherals, indexed as the firmware numbers them. What each
    /// index means depends on [`CentralSide`] (see [`BatteryLayout`]).
    pub peripherals: [Option<u8>; 3],
}

/// Which peripheral index plays which part, for [`CentralSide::Right`] /
/// [`Left`](CentralSide::Left) (`half`, `aux1`, `aux2`) and for
/// [`CentralSide::Aux`] (`left`, `right`, `aux2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryLayout {
    pub side: CentralSide,
    /// `ZMK_STATUS_ADV_HALF_PERIPHERAL` (default 0): the other keyboard half.
    pub half: usize,
    /// `ZMK_STATUS_ADV_AUX1_PERIPHERAL` (default 1).
    pub aux1: usize,
    /// `ZMK_STATUS_ADV_AUX2_PERIPHERAL` (default 2).
    pub aux2: usize,
    /// `ZMK_STATUS_ADV_LEFT_PERIPHERAL` (default 0), `Aux` only.
    pub left: usize,
    /// `ZMK_STATUS_ADV_RIGHT_PERIPHERAL` (default 1), `Aux` only.
    pub right: usize,
}

impl BatteryLayout {
    pub const fn new(side: CentralSide) -> Self {
        Self {
            side,
            half: 0,
            aux1: 1,
            aux2: 2,
            left: 0,
            right: 1,
        }
    }

    /// Map to the wire's `(battery_level, peripheral_battery[3])`, i.e.
    /// `(left arc, [right arc, aux1, aux2])`, exactly as
    /// `build_manufacturer_payload()` does for each `CENTRAL_SIDE`.
    pub fn arrange(&self, b: &Batteries) -> (u8, [u8; 3]) {
        let level = |v: Option<u8>| v.unwrap_or(0).min(100);
        let peri = |i: usize| level(b.peripherals.get(i).copied().flatten());
        let own = level(b.own);
        match self.side {
            CentralSide::Left => (own, [peri(self.half), peri(self.aux1), peri(self.aux2)]),
            CentralSide::Right => (peri(self.half), [own, peri(self.aux1), peri(self.aux2)]),
            CentralSide::Aux => (peri(self.left), [peri(self.right), own, peri(self.aux2)]),
        }
    }
}

/// Everything the payload carries, in host-friendly form. [`Status::encode`]
/// turns it into the 26 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub version: Version,
    /// Left arc on the scanner, 0..=100.
    pub battery_level: u8,
    pub active_layer: u8,
    /// BLE profile, 0..=4; masked to 3 bits.
    pub profile: u8,
    pub connection_count: u8,
    /// [`status_flag`] bits.
    pub status_flags: u8,
    pub device_role: DeviceRole,
    pub device_index: u8,
    /// Right arc, Aux1, Aux2.
    pub peripheral_battery: [u8; 3],
    /// Not NUL-terminated; pad with zeros. See [`layer_name`].
    pub layer_name: [u8; 4],
    /// Stored in memory order (not little-endian); see [`keyboard_id`].
    pub keyboard_id: [u8; 4],
    /// [`modifier_flag`] bits, folded as ZMK does: see [`fold_modifiers`].
    pub modifier_flags: u8,
    pub wpm: u8,
    /// 0 = every scanner accepts it.
    pub channel: u8,
}

impl Status {
    /// A payload that says nothing: standalone, layer 0, no batteries.
    pub const fn empty() -> Self {
        Self {
            version: Version::DEFAULT,
            battery_level: 0,
            active_layer: 0,
            profile: 0,
            connection_count: 1,
            status_flags: 0,
            device_role: DeviceRole::Standalone,
            device_index: 0,
            peripheral_battery: [0; 3],
            layer_name: [0; 4],
            keyboard_id: [0; 4],
            modifier_flags: 0,
            wpm: 0,
            channel: 0,
        }
    }

    /// The 26-byte `struct zmk_status_adv_data`.
    pub fn encode(&self) -> [u8; PAYLOAD_LEN] {
        let mut p = [0u8; PAYLOAD_LEN];
        p[0..2].copy_from_slice(&MANUFACTURER_ID);
        p[2..4].copy_from_slice(&SERVICE_UUID);
        p[4] = self.version.version_byte();
        p[5] = self.battery_level.min(100);
        p[6] = self.active_layer;
        p[7] = self.version.profile_slot_byte(self.profile);
        p[8] = self.connection_count;
        p[9] = self.status_flags;
        p[10] = self.device_role as u8;
        p[11] = self.device_index;
        p[12..15].copy_from_slice(&self.peripheral_battery);
        p[15..19].copy_from_slice(&self.layer_name);
        p[19..23].copy_from_slice(&self.keyboard_id);
        p[23] = self.modifier_flags;
        p[24] = self.wpm;
        p[25] = self.channel;
        p
    }

    /// The payload wrapped as an AD structure: `[27, 0xFF, payload]`.
    pub fn encode_ad_structure(&self) -> [u8; AD_STRUCTURE_LEN] {
        ad_structure(&self.encode())
    }
}

/// Wrap a payload as the manufacturer-specific-data AD structure.
pub fn ad_structure(payload: &[u8; PAYLOAD_LEN]) -> [u8; AD_STRUCTURE_LEN] {
    let mut s = [0u8; AD_STRUCTURE_LEN];
    s[0] = (PAYLOAD_LEN + 1) as u8;
    s[1] = AD_TYPE_MANUFACTURER_DATA;
    s[2..].copy_from_slice(payload);
    s
}

/// The 4-byte `layer_name` field: the first four bytes of `name`, zero-padded
/// and **not** terminated (the scanner reads it with `%.4s`); or `L<n>` when
/// the firmware has no name for the layer, with `n = layer % 10` as ZMK's
/// `snprintf("L%d", layer % 10)` gives.
pub fn layer_name(name: Option<&str>, layer: u8) -> [u8; 4] {
    let mut out = [0u8; 4];
    match name {
        Some(n) if !n.is_empty() => {
            let bytes = n.as_bytes();
            let len = bytes.len().min(4);
            out[..len].copy_from_slice(&bytes[..len]);
        }
        _ => {
            out[0] = b'L';
            out[1] = b'0' + layer % 10;
        }
    }
    out
}

/// The 4-byte `keyboard_id`: ZMK hashes the hardware id bytes with
/// `h = h * 31 + b` (wrapping) and `memcpy`s the `uint32_t`, so on a
/// little-endian target the bytes land least-significant first. The value
/// only has to be stable per device; the scanner keys its slots on it.
pub fn keyboard_id(hardware_id: &[u8]) -> [u8; 4] {
    let h = hardware_id
        .iter()
        .fold(0u32, |h, &b| h.wrapping_mul(31).wrapping_add(b as u32));
    h.to_le_bytes()
}

/// Fold a HID modifier byte the way ZMK's sender does: it does not tell left
/// from right, so any Ctrl lights both `LCTL` and `RCTL`, and so on. The
/// scanner's widget was built against that, so the RMK sender does the same
/// even though RMK knows which side was pressed.
pub fn fold_modifiers(hid_modifiers: u8) -> u8 {
    use modifier_flag::*;
    let mut flags = 0;
    if hid_modifiers & (LCTL | RCTL) != 0 {
        flags |= LCTL | RCTL;
    }
    if hid_modifiers & (LSFT | RSFT) != 0 {
        flags |= LSFT | RSFT;
    }
    if hid_modifiers & (LALT | RALT) != 0 {
        flags |= LALT | RALT;
    }
    if hid_modifiers & (LGUI | RGUI) != 0 {
        flags |= LGUI | RGUI;
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A payload worked out by hand from `status_advertisement.h`, field by
    /// field, for a split central on the right side: 85% central, 77% left
    /// half, layer 2 named "NAV", profile 1, USB and BLE up, Shift held,
    /// 42 WPM, channel 0, module 2.2.3-dev.
    #[test]
    fn encodes_the_zmk_layout_byte_for_byte() {
        let layout = BatteryLayout::new(CentralSide::Right);
        let (left_arc, arcs) = layout.arrange(&Batteries {
            own: Some(85),
            peripherals: [Some(77), None, None],
        });
        let s = Status {
            version: Version::DEFAULT,
            battery_level: left_arc,
            active_layer: 2,
            profile: 1,
            connection_count: 2,
            status_flags: status_flag::USB_CONNECTED
                | status_flag::USB_HID_READY
                | status_flag::BLE_CONNECTED
                | status_flag::BLE_BONDED,
            device_role: DeviceRole::Central,
            device_index: 0,
            peripheral_battery: arcs,
            layer_name: layer_name(Some("NAV"), 2),
            keyboard_id: [0x78, 0x56, 0x34, 0x12],
            modifier_flags: fold_modifiers(modifier_flag::LSFT),
            wpm: 42,
            channel: 0,
        };
        let expected: [u8; 26] = [
            0xFF,
            0xFF, // manufacturer_id
            0xAB,
            0xCD,        // service_uuid
            0x22,        // version 2.2
            77,          // battery_level = left arc = peripheral half (central is RIGHT)
            2,           // active_layer
            0b0101_1001, // profile_slot: dev=1, patch=3, profile=1
            2,           // connection_count
            0b0011_1100, // status_flags: USB_CONNECTED|USB_HID_READY|BLE_CONNECTED|BLE_BONDED
            1,           // device_role CENTRAL
            0,           // device_index
            85,
            0,
            0, // peripheral_battery: right arc = central, aux1, aux2
            b'N',
            b'A',
            b'V',
            0, // layer_name
            0x78,
            0x56,
            0x34,
            0x12,        // keyboard_id, memory order
            0b0010_0010, // modifier_flags: LSFT|RSFT
            42,          // wpm
            0,           // channel
        ];
        assert_eq!(s.encode(), expected);
    }

    #[test]
    fn ad_structure_is_28_bytes_with_length_and_type() {
        let s = Status::empty().encode_ad_structure();
        assert_eq!(s.len(), 28);
        assert_eq!(
            s[0], 27,
            "length covers the type byte and the 26-byte payload"
        );
        assert_eq!(s[1], 0xFF);
        assert_eq!(&s[2..6], &[0xFF, 0xFF, 0xAB, 0xCD]);
        // With a 3-byte Flags structure in front this is a full legacy AD.
        assert_eq!(3 + s.len(), 31);
    }

    #[test]
    fn version_encoding_matches_the_zmk_macros() {
        let v = Version {
            major: 2,
            minor: 2,
            patch: 3,
            dev: false,
        };
        assert_eq!(v.version_byte(), 0x22);
        assert_eq!(v.profile_slot_byte(4), (3 << 3) | 4);
        let dev = Version { dev: true, ..v };
        assert_eq!(dev.profile_slot_byte(0), (1 << 6) | (3 << 3));
        // Profile is masked to 3 bits, as `(profile) & 0x07`.
        assert_eq!(v.profile_slot_byte(0xFF), (3 << 3) | 7);
    }

    #[test]
    fn layer_name_is_four_bytes_unterminated_or_l_n() {
        assert_eq!(layer_name(Some("NAV"), 1), *b"NAV\0");
        assert_eq!(layer_name(Some("NUMBERS"), 1), *b"NUMB");
        assert_eq!(layer_name(Some("BASE"), 0), *b"BASE");
        assert_eq!(layer_name(None, 3), *b"L3\0\0");
        assert_eq!(
            layer_name(Some(""), 12),
            *b"L2\0\0",
            "ZMK prints layer % 10"
        );
    }

    #[test]
    fn keyboard_id_is_the_31_hash_in_memory_order() {
        // h = ((0*31 + 1)*31 + 2)*31 + 3 = 961 + 62 + 3 = 1026 = 0x0402
        assert_eq!(keyboard_id(&[1, 2, 3]), 0x0402u32.to_le_bytes());
        // Wraps instead of overflowing on long ids.
        let _ = keyboard_id(&[0xFF; 16]);
        // Stable and distinct.
        assert_eq!(keyboard_id(&[9, 9]), keyboard_id(&[9, 9]));
        assert_ne!(keyboard_id(&[9, 9]), keyboard_id(&[9, 8]));
    }

    #[test]
    fn modifiers_fold_left_and_right_together() {
        use modifier_flag::*;
        assert_eq!(fold_modifiers(0), 0);
        assert_eq!(fold_modifiers(RCTL), LCTL | RCTL);
        assert_eq!(fold_modifiers(LSFT | RGUI), LSFT | RSFT | LGUI | RGUI);
        assert_eq!(fold_modifiers(0xFF), 0xFF);
    }

    #[test]
    fn battery_layout_follows_central_side() {
        let b = Batteries {
            own: Some(50),
            peripherals: [Some(61), Some(72), Some(83)],
        };
        // Central on the right: own battery is the right arc.
        assert_eq!(
            BatteryLayout::new(CentralSide::Right).arrange(&b),
            (61, [50, 72, 83])
        );
        // Central on the left: own battery is the left arc.
        assert_eq!(
            BatteryLayout::new(CentralSide::Left).arrange(&b),
            (50, [61, 72, 83])
        );
        // Trackball central: halves are peripherals 0/1, own battery is Aux1.
        assert_eq!(
            BatteryLayout::new(CentralSide::Aux).arrange(&b),
            (61, [72, 50, 83])
        );
        // Missing readings are 0 = N/A; out-of-range levels are clamped.
        let none = Batteries {
            own: Some(200),
            peripherals: [None; 3],
        };
        assert_eq!(
            BatteryLayout::new(CentralSide::Left).arrange(&none),
            (100, [0, 0, 0])
        );
    }
}
