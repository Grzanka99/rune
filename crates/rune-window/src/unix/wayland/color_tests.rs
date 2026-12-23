use super::{Luminances, ScreenInfo};
use crate::platform::wayland::WaylandDisplayLevels;

fn levels(luminances: Option<(u32, u32, u32)>, target_max: Option<u32>) -> Option<WaylandDisplayLevels> {
    let luminances = luminances.map(|(min, max, reference)| Luminances { min, max, reference });
    ScreenInfo { luminances, target_max }.levels().map(|(_, levels)| levels)
}

#[test]
fn hdr_screen_has_room_above_reference_white() {
    let l = levels(Some((50, 1015, 203)), Some(1015)).unwrap();
    assert_eq!((l.peak_nits, l.white_nits), (1015.0, 203.0));
    assert!((l.headroom() - 5.0).abs() < 1e-6);
}

#[test]
fn target_peak_wins_over_the_encoding_range() {
    let l = levels(Some((50, 10_000, 203)), Some(600)).unwrap();
    assert_eq!(l.peak_nits, 600.0);
    let l = levels(Some((50, 800, 203)), Some(0)).unwrap();
    assert_eq!(l.peak_nits, 800.0);
}

#[test]
fn sdr_screen_has_no_headroom() {
    assert_eq!(levels(Some((2000, 80, 80)), Some(80)).unwrap().headroom(), 1.0);
    // A peak below white never darkens the picture.
    assert_eq!(levels(Some((0, 100, 203)), None).unwrap().headroom(), 1.0);
}

#[test]
fn missing_or_senseless_levels_are_ignored() {
    assert_eq!(levels(None, Some(1000)), None);
    assert_eq!(levels(Some((0, 1000, 0)), None), None);
    assert_eq!(levels(Some((800_000, 1000, 80)), None), None);
}
