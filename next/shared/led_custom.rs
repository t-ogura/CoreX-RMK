//! Compact settings in existing, physically unused Vial cells. No storage migration.
use super::{Color, Frame, OFF};

// Raytac physical coordinates (Studio applies its existing matrix permutation).
pub const CELLS: [(usize, u8, u8); 12] = [
    (3,0,6), (3,1,6), (3,3,6), (3,4,6), (3,5,6), (3,7,6),
    (4,1,6), (4,3,6), (4,4,6),
    // Append rather than shifting the stored mode and Caps Lock settings.
    (7,0,6), (8,0,6), (9,0,6),
];
pub const DEFAULTS: [u8; 12] = [0,3,5,4,6,2,7,1,0,0,0,0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings(pub [u8; 12]);
impl Settings {
    pub fn decode(ids: [Option<u8>; 12]) -> Self {
        Self(core::array::from_fn(|i| ids[i].filter(|v| *v <= if i==7 {2} else if i==8 {1} else {7}).unwrap_or(DEFAULTS[i])))
    }
}

#[derive(Debug)]
pub struct Custom {
    settings: Settings,
    layer: u8,
    until: u64,
    caps: bool,
}
impl Custom {
    pub const fn new() -> Self { Self {settings:Settings(DEFAULTS),layer:0,until:0,caps:false} }
    pub fn refresh(&mut self, settings: Settings, layer: u8, caps: bool, now: u64) {
        if self.layer!=layer || self.settings!=settings { self.until=now+1_000; }
        self.layer=layer;
        self.settings=settings;
        self.caps=caps;
    }
    pub fn sleep(&mut self) { self.until=0; }
    pub fn sample(&self, now: u64) -> (Frame, Option<u64>) {
        let palette=[Color::Off,Color::Red,Color::Green,Color::Blue,Color::Amber,Color::Cyan,Color::Magenta,Color::White];
        let mut frame=OFF;
        let mut deadline=None;
        if self.settings.0[8]==1 && self.caps { frame.0=Color::White; }
        let mode=self.settings.0[7];
        if mode==2 || mode==1 && now<self.until {
            let slot=match self.layer {0..=6 => Some(self.layer as usize),7..=9 => Some(self.layer as usize+2),_ => None};
            frame.1=slot.map_or(Color::Off, |i| palette[usize::from(self.settings.0[i])]);
            if mode==1 && frame.1!=Color::Off { deadline=Some(self.until); }
        }
        (frame,deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn defaults_and_corrupt_values_are_bounded() {
        assert_eq!(Settings::decode([None;12]),Settings(DEFAULTS));
        assert_eq!(Settings::decode([Some(255);12]),Settings(DEFAULTS));
        assert_eq!(Settings::decode([Some(0);12]),Settings([0;12]));
    }
    #[test] fn new_layer_colors_do_not_shift_mode_or_caps_settings() {
        let mut c=Custom::new();let mut s=Settings(DEFAULTS);s.0[7]=2;s.0[8]=1;
        for layer in 7..=9 {
            s.0[layer+2]=1;
            c.refresh(s,layer as u8,true,0);
            assert_eq!(c.sample(5000),(Frame(Color::White,Color::Red),None));
        }
        c.refresh(s,10,false,0);assert_eq!(c.sample(5000),(OFF,None));
    }
    #[test] fn brief_is_not_restarted_by_repeated_events_and_off_has_no_timer() {
        let mut c=Custom::new(); let s=Settings(DEFAULTS);
        assert_eq!(c.sample(0),(OFF,None));
        c.refresh(s,1,false,100);
        assert_eq!(c.sample(100),(Frame(Color::Off,Color::Blue),Some(1100)));
        c.refresh(s,1,false,500);
        assert_eq!(c.sample(1100),(OFF,None));
        c.refresh(s,0,false,1200);
        assert_eq!(c.sample(1200),(OFF,None));
    }
    #[test] fn held_layer_caps_and_sleep_do_not_need_idle_timers() {
        let mut c=Custom::new(); let mut s=Settings(DEFAULTS);s.0[7]=2;s.0[8]=1;
        c.refresh(s,3,true,0);
        assert_eq!(c.sample(10000),(Frame(Color::White,Color::Amber),None));
        s.0[7]=1;c.refresh(s,3,false,10001);c.sleep();
        assert_eq!(c.sample(10002),(OFF,None));
    }
}
