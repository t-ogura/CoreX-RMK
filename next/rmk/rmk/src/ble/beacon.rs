//! A beacon: application bytes broadcast next to RMK's own advertising.
//!
//! Some peers never connect to the keyboard and only listen — a status
//! display that shows the layer and battery of whatever keyboard is nearby,
//! say. RMK's own advertisements are for the hosts that do connect, and stop
//! once one has. This module keeps a second, non-connectable presence on the
//! air that those listeners can follow, carrying whatever bytes the
//! application publishes on [`BEACON`], without getting in the way of the
//! keyboard's own advertising:
//!
//! - **While RMK advertises** (`BleState::Advertising`), the beacon rides in
//!   the scan response of RMK's advertisement, which RMK leaves empty. Nothing
//!   about the connectable advertisement changes; an active scanner simply
//!   gets the bytes along with it.
//! - **While a host is connected, or advertising has timed out**
//!   (`Connected`, `Inactive`), the legacy advertising set is free, so the
//!   beacon advertises by itself: `ADV_SCAN_IND` with Flags + the bytes in the
//!   AD and the device name in the scan response. Scan responses rarely reach
//!   a listener while the radio is busy with a connection, so every
//!   [`NAME_PERIOD`] the AD carries the name instead, for one advertising
//!   interval, and then the bytes again.
//! - **The moment RMK wants the advertising set back** (`Advertising` again),
//!   the beacon's advertiser is dropped. `Peripheral::advertise` waits for the
//!   set rather than failing, so the hand-over costs RMK a few milliseconds at
//!   most.
//! - **Asleep** ([`SleepStateEvent`] true), or after [`Beacon::stop`], the
//!   beacon sends nothing.
//!
//! A frame carries the advertising interval to use while the beacon
//! advertises by itself; publishing a frame with a different interval
//! restarts that advertisement, so the application can advertise fast while
//! something changes and slowly while idle.
//!
//! The frame format is the application's: a manufacturer-specific-data AD
//! structure of up to [`MAX_DATA_LEN`] bytes (company identifier included),
//! which is what fits a 31-byte legacy advertisement beside the Flags. When
//! to publish — rates, bursts — is the application's as well; this module only
//! puts the latest frame on the air and keeps it there.

use core::cell::RefCell;

use embassy_futures::select::{Either3, Either4, select3, select4};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use rmk_types::ble::BleState;
use trouble_host::prelude::*;

use crate::RawMutex;
use crate::ble_stack::ExtAdvCmds;
use crate::event::{ConnectionStatusChangeEvent, EventSubscriber, SleepStateEvent, SubscribableEvent};

/// Bytes a frame may carry: a legacy advertisement less Flags (3) and the
/// structure's own length and type bytes (2).
pub const MAX_DATA_LEN: usize = 31 - 3 - 2;

/// One beacon frame. Published on [`BEACON`]; the latest one stays on the
/// air until the next.
#[derive(Clone, Copy, Debug)]
pub struct BeaconFrame {
    /// The manufacturer-specific data after the AD type byte: company
    /// identifier (little-endian) followed by the application's bytes. Only
    /// the first `len` bytes are used.
    pub data: [u8; MAX_DATA_LEN],
    pub len: u8,
    /// Advertising interval when the beacon advertises by itself.
    pub interval: Duration,
}

impl BeaconFrame {
    /// A frame carrying `data`, truncated to [`MAX_DATA_LEN`].
    pub fn new(data: &[u8], interval: Duration) -> Self {
        let mut buf = [0u8; MAX_DATA_LEN];
        let len = data.len().min(MAX_DATA_LEN);
        buf[..len].copy_from_slice(&data[..len]);
        Self {
            data: buf,
            len: len as u8,
            interval,
        }
    }

    fn data(&self) -> &[u8] {
        &self.data[..self.len as usize]
    }
}

/// The application's side of the beacon: a mailbox for the latest frame.
pub struct Beacon {
    frame: Mutex<RawMutex, RefCell<Option<BeaconFrame>>>,
    changed: Signal<RawMutex, ()>,
}

/// The one beacon. `BleTransport` runs its radio side when the `beacon`
/// feature is on; the application publishes frames here.
pub static BEACON: Beacon = Beacon::new();

impl Beacon {
    pub const fn new() -> Self {
        Self {
            frame: Mutex::new(RefCell::new(None)),
            changed: Signal::new(),
        }
    }

    /// Replace the frame on the air. Cheap; call it as often as the frame
    /// changes (each call is one or two HCI commands on the radio side).
    pub fn publish(&self, frame: BeaconFrame) {
        self.frame.lock(|f| f.replace(Some(frame)));
        self.changed.signal(());
    }

    /// Take the beacon off the air until the next [`publish`](Self::publish).
    pub fn stop(&self) {
        self.frame.lock(|f| f.replace(None));
        self.changed.signal(());
    }

    fn frame(&self) -> Option<BeaconFrame> {
        self.frame.lock(|f| *f.borrow())
    }
}

impl Default for Beacon {
    fn default() -> Self {
        Self::new()
    }
}

/// What the beacon does in a given keyboard state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Nothing on the air.
    Stopped,
    /// Ride RMK's advertisement: frame in its scan response.
    Piggyback,
    /// Advertise by itself: non-connectable, frame in the AD, name in the scan response.
    Own,
}

fn mode_for(sleeping: bool, ble: BleState) -> Mode {
    match (sleeping, ble) {
        (true, _) => Mode::Stopped,
        (false, BleState::Advertising) => Mode::Piggyback,
        (false, BleState::Connected | BleState::Inactive) => Mode::Own,
    }
}

const FLAGS: [u8; 3] = [0x02, 0x01, LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED];
/// How often the beacon's own advertisement carries the name in the AD.
pub const NAME_PERIOD: Duration = Duration::from_secs(5);
/// Legacy advertising adds up to 10 ms of random delay per event.
const ADV_DELAY_MAX: Duration = Duration::from_millis(10);
const AD_TYPE_COMPLETE_LOCAL_NAME: u8 = 0x09;
const AD_TYPE_MANUFACTURER_DATA: u8 = 0xFF;

/// `[len, 0xFF, data]`, the frame as an AD structure.
fn msd_structure(frame: &BeaconFrame, out: &mut [u8; 31]) -> usize {
    let data = frame.data();
    out[0] = (data.len() + 1) as u8;
    out[1] = AD_TYPE_MANUFACTURER_DATA;
    out[2..2 + data.len()].copy_from_slice(data);
    2 + data.len()
}

/// `[len, 0x09, name]`, the name as an AD structure, truncated to `max`.
fn name_structure(name: &str, max: usize, out: &mut [u8]) -> usize {
    let name = name.as_bytes();
    let len = name.len().min(max);
    out[0] = (len + 1) as u8;
    out[1] = AD_TYPE_COMPLETE_LOCAL_NAME;
    out[2..2 + len].copy_from_slice(&name[..len]);
    2 + len
}

/// The beacon's own advertisement: Flags + (frame or name) in the AD, name in
/// the scan response.
struct OwnAdv {
    ad: [u8; 31],
    ad_len: usize,
    scan: [u8; 31],
    scan_len: usize,
}

impl OwnAdv {
    fn build(frame: &BeaconFrame, name: &str, name_in_ad: bool) -> Self {
        let mut ad = [0u8; 31];
        ad[..3].copy_from_slice(&FLAGS);
        let ad_len = 3 + if name_in_ad {
            name_structure(name, 31 - 3 - 2, &mut ad[3..])
        } else {
            let mut msd = [0u8; 31];
            let n = msd_structure(frame, &mut msd);
            ad[3..3 + n].copy_from_slice(&msd[..n]);
            n
        };
        let mut scan = [0u8; 31];
        let scan_len = name_structure(name, 31 - 2, &mut scan);
        Self {
            ad,
            ad_len,
            scan,
            scan_len,
        }
    }

    fn advertisement(&self) -> Advertisement<'_> {
        Advertisement::NonconnectableScannableUndirected {
            adv_data: &self.ad[..self.ad_len],
            scan_data: &self.scan[..self.scan_len],
        }
    }

    /// The controller may pick anything between `interval` and this.
    fn interval_max(frame: &BeaconFrame) -> Duration {
        frame.interval + Duration::from_millis(50)
    }

    fn params(&self, frame: &BeaconFrame) -> AdvertisementParameters {
        AdvertisementParameters {
            primary_phy: PhyKind::Le1M,
            secondary_phy: PhyKind::Le1M,
            tx_power: TxPower::Plus8dBm,
            interval_min: frame.interval,
            // Let the controller spread the interval, as ZMK's 100–150 ms
            // range does, so two beacons do not lock step.
            interval_max: Self::interval_max(frame),
            ..Default::default()
        }
    }
}

/// The current frame as scan response data for the keyboard's own advertisement;
/// 0 when there is none. Extended advertising starts from cleared sets, so the
/// data has to go out with the advertisement itself.
pub(crate) fn scan_response(out: &mut [u8; 31]) -> usize {
    match BEACON.frame() {
        Some(frame) if !crate::state::current_sleep_state() => msd_structure(&frame, out),
        _ => 0,
    }
}

/// Start advertising with one set, over whichever HCI commands this build uses.
async fn start<'d, C: Controller + ExtAdvCmds>(
    peripheral: &mut Peripheral<'d, C, DefaultPacketPool>,
    params: AdvertisementParameters,
    data: Advertisement<'_>,
) -> Result<Advertiser<'d, C, DefaultPacketPool>, BleHostError<C::Error>> {
    #[cfg(feature = "ext_adv")]
    {
        let sets = [AdvertisementSet {
            params,
            data,
            address: None,
        }];
        let mut handles = AdvertisementSet::handles(&sets);
        peripheral.advertise_ext(&sets, &mut handles).await
    }
    #[cfg(not(feature = "ext_adv"))]
    peripheral.advertise(&params, data).await
}

/// Replace advertising data in place.
async fn update<C: Controller + ExtAdvCmds>(
    peripheral: &mut Peripheral<'_, C, DefaultPacketPool>,
    data: Advertisement<'_>,
) -> Result<(), BleHostError<C::Error>> {
    #[cfg(feature = "ext_adv")]
    {
        let sets = [AdvertisementSet {
            params: AdvertisementParameters::default(),
            data,
            address: None,
        }];
        let mut handles = AdvertisementSet::handles(&sets);
        peripheral.update_adv_data_ext(&sets, &mut handles).await
    }
    #[cfg(not(feature = "ext_adv"))]
    peripheral.update_adv_data(data).await
}

/// Replace the data of the beacon's own advertisement while it runs.
async fn update_own<C: Controller + ExtAdvCmds>(
    peripheral: &mut Peripheral<'_, C, DefaultPacketPool>,
    frame: &BeaconFrame,
    name: &str,
    name_in_ad: bool,
) {
    let own = OwnAdv::build(frame, name, name_in_ad);
    if let Err(e) = update(peripheral, own.advertisement()).await {
        #[cfg(feature = "defmt")]
        let e = defmt::Debug2Format(&e);
        warn!("[beacon] advertisement update failed: {:?}", e);
    }
}

/// Put the frame in RMK's scan response. Harmless when RMK is not actually
/// advertising yet: the controller keeps scan response data across enables.
async fn piggyback<C: Controller + ExtAdvCmds>(
    peripheral: &mut Peripheral<'_, C, DefaultPacketPool>,
    frame: &BeaconFrame,
) {
    let mut scan = [0u8; 31];
    let n = msd_structure(frame, &mut scan);
    // `adv_data` empty: only LE Set Scan Response Data is sent, so RMK's AD
    // is untouched. The non-connectable variant is used because the
    // connectable one insists on Flags in `adv_data`.
    let adv = Advertisement::NonconnectableScannableUndirected {
        adv_data: &[],
        scan_data: &scan[..n],
    };
    if let Err(e) = update(peripheral, adv).await {
        #[cfg(feature = "defmt")]
        let e = defmt::Debug2Format(&e);
        debug!("[beacon] scan response update failed: {:?}", e);
    }
}

/// The radio side. Runs forever on the BLE transport's stack, beside RMK's
/// own connection loop.
pub(crate) async fn run_beacon<C: Controller + ExtAdvCmds>(stack: &Stack<'_, C, DefaultPacketPool>, name: &str) -> ! {
    let mut peripheral = stack.peripheral();
    let mut status_sub = ConnectionStatusChangeEvent::subscriber();
    let mut sleep_sub = SleepStateEvent::subscriber();

    let mut ble = crate::state::current_ble_status().state;
    let mut sleeping = crate::state::current_sleep_state();

    loop {
        let mode = mode_for(sleeping, ble);
        let frame = BEACON.frame();
        debug!("[beacon] mode {:?}", mode as u8);

        match (mode, frame) {
            (Mode::Stopped, _) | (_, None) => {
                // Nothing to send: wait for a frame or a state change.
                match select3(BEACON.changed.wait(), status_sub.next_event(), sleep_sub.next_event()).await {
                    Either3::First(()) => {}
                    Either3::Second(ev) => ble = ev.0.selected_profile().state,
                    Either3::Third(ev) => sleeping = ev.0,
                }
            }
            (Mode::Piggyback, Some(frame)) => {
                piggyback(&mut peripheral, &frame).await;
                match select3(BEACON.changed.wait(), status_sub.next_event(), sleep_sub.next_event()).await {
                    Either3::First(()) => {}
                    Either3::Second(ev) => ble = ev.0.selected_profile().state,
                    Either3::Third(ev) => sleeping = ev.0,
                }
            }
            (Mode::Own, Some(mut frame)) => {
                let own = OwnAdv::build(&frame, name, false);
                // `advertise` waits for the set if RMK still holds it; a state
                // change while waiting abandons the attempt so RMK is never
                // blocked by us.
                let advertiser = match select3(
                    start(&mut peripheral, own.params(&frame), own.advertisement()),
                    status_sub.next_event(),
                    sleep_sub.next_event(),
                )
                .await
                {
                    Either3::First(Ok(advertiser)) => advertiser,
                    Either3::First(Err(e)) => {
                        #[cfg(feature = "defmt")]
                        let e = defmt::Debug2Format(&e);
                        warn!("[beacon] advertise failed: {:?}", e);
                        Timer::after_millis(200).await;
                        continue;
                    }
                    Either3::Second(ev) => {
                        ble = ev.0.selected_profile().state;
                        continue;
                    }
                    Either3::Third(ev) => {
                        sleeping = ev.0;
                        continue;
                    }
                };
                info!("[beacon] advertising on our own");

                // Hold the advertiser and refresh its data until the state
                // moves on. Dropping it disables the advertising set.
                //
                // The name takes the AD's place once per NAME_PERIOD, for
                // long enough that one advertising event goes out with it,
                // then the frame comes back: a listener that has never heard
                // the scan response still learns the name within seconds, and
                // the frame is on the air the rest of the time.
                let mut name_in_ad = false;
                let mut name_at = Instant::now() + NAME_PERIOD;
                loop {
                    match select4(
                        BEACON.changed.wait(),
                        status_sub.next_event(),
                        sleep_sub.next_event(),
                        Timer::at(name_at),
                    )
                    .await
                    {
                        Either4::First(()) => match BEACON.frame() {
                            // A new interval needs a new advertising set; the
                            // outer loop starts one with the latest frame.
                            Some(f) if f.interval != frame.interval => break,
                            Some(f) => {
                                frame = f;
                                if !name_in_ad {
                                    update_own(&mut peripheral, &frame, name, false).await;
                                }
                            }
                            None => break,
                        },
                        Either4::Second(ev) => {
                            ble = ev.0.selected_profile().state;
                            if mode_for(sleeping, ble) != Mode::Own {
                                break;
                            }
                        }
                        Either4::Third(ev) => {
                            sleeping = ev.0;
                            if mode_for(sleeping, ble) != Mode::Own {
                                break;
                            }
                        }
                        Either4::Fourth(()) => {
                            name_in_ad = !name_in_ad;
                            update_own(&mut peripheral, &frame, name, name_in_ad).await;
                            name_at = Instant::now()
                                + if name_in_ad {
                                    OwnAdv::interval_max(&frame) + ADV_DELAY_MAX
                                } else {
                                    NAME_PERIOD
                                };
                        }
                    }
                }
                drop(advertiser);
                info!("[beacon] released the advertising set");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_follows_sleep_then_ble_state() {
        assert_eq!(mode_for(true, BleState::Connected), Mode::Stopped);
        assert_eq!(mode_for(false, BleState::Advertising), Mode::Piggyback);
        assert_eq!(mode_for(false, BleState::Connected), Mode::Own);
        assert_eq!(mode_for(false, BleState::Inactive), Mode::Own);
    }

    #[test]
    fn own_advertisement_fills_the_legacy_budget_exactly_with_a_full_frame() {
        let frame = BeaconFrame::new(&[0xAB; MAX_DATA_LEN], Duration::from_millis(100));
        let own = OwnAdv::build(&frame, "Xiao RMK Beacon", false);
        assert_eq!(own.ad_len, 31);
        assert_eq!(&own.ad[..3], &FLAGS);
        assert_eq!(own.ad[3], 27);
        assert_eq!(own.ad[4], 0xFF);
        assert_eq!(&own.scan[..2], &[16, 0x09]);
        assert_eq!(&own.scan[2..own.scan_len], b"Xiao RMK Beacon");
    }

    #[test]
    fn name_in_ad_swaps_the_frame_for_the_name() {
        let frame = BeaconFrame::new(&[1, 2, 3], Duration::from_millis(100));
        let own = OwnAdv::build(&frame, "Kbd", true);
        assert_eq!(&own.ad[..own.ad_len], &[0x02, 0x01, 0x06, 4, 0x09, b'K', b'b', b'd']);
    }

    #[test]
    fn long_names_are_truncated_to_fit() {
        let frame = BeaconFrame::new(&[], Duration::from_millis(100));
        let long = "0123456789abcdef0123456789abcdef";
        let own = OwnAdv::build(&frame, long, true);
        assert_eq!(own.ad_len, 31);
        assert_eq!(own.scan_len, 31);
    }

    #[test]
    fn frames_longer_than_the_budget_are_truncated() {
        let frame = BeaconFrame::new(&[7; 40], Duration::from_millis(100));
        assert_eq!(frame.len as usize, MAX_DATA_LEN);
    }
}
