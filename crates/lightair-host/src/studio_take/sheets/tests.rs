//! Where overlays go in the videos they share: each whole, apart from the others, in as many
//! videos as the encoder's limits need, and a place given to another only once it's let go.

use super::*;

const HD: (u32, u32) = (1920, 1080);

/// A sheet of `size` with `overlays` in it, laid out as they pack.
fn sheet(overlays: &[(Id, (u32, u32))]) -> Sheet {
    let sizes: Vec<_> = overlays.iter().map(|o| o.1).collect();
    let mut laid = pack(&sizes);
    assert_eq!(laid.len(), 1, "one video holds them");
    let (size, places) = laid.remove(0);
    let place = |(i, at): (usize, At)| Place { source: overlays[i].0, at, hidden_ms: None };
    Sheet {
        key: Id::new(),
        scene: Id::new(),
        fps: (60, 1),
        file: "Overlays.mp4".into(),
        size,
        places: places.into_iter().map(place).collect(),
    }
}

fn place_of(s: &Sheet, source: Id) -> Option<At> {
    s.places.iter().find(|p| p.source == source).map(|p| p.at)
}

/// Every place on the grid, inside `size`, and at least 16 clear pixels from the others.
fn assert_apart(size: (u32, u32), places: &[At]) {
    for (i, a) in places.iter().enumerate() {
        assert!(a[0] % 16 == 0 && a[1] % 16 == 0, "off the grid: {a:?}");
        assert!(a[0] + a[2] <= size.0 && a[1] + a[3] <= size.1, "{a:?} is outside {size:?}");
        for b in &places[i + 1..] {
            let clear = |k: usize| a[k] + a[k + 2] + 16 <= b[k] || b[k] + b[k + 2] + 16 <= a[k];
            assert!(clear(0) || clear(1), "{a:?} and {b:?} are too close");
        }
    }
}

#[test]
fn overlays_are_packed_whole_apart_and_each_once_within_what_the_encoder_takes() {
    let mut sets = vec![
        vec![HD],
        vec![HD, (400, 800), (400, 800), (700, 120), (700, 120)],
        vec![(2, 2); 40],
        vec![(3840, 2160), (3840, 2160), HD, HD, HD, HD, HD, (3840, 16), (16, 3840)],
    ];
    // and sizes of every sort, the same every run
    let mut n = 7u32;
    let mut any = |most: u32| {
        n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        2 + (n >> 8) % (most / 2) * 2
    };
    sets.extend((1..12).map(|k| (0..k * 2).map(|_| (any(2_000), any(1_200))).collect()));
    for sizes in sets {
        let sheets = pack(&sizes);
        let mut seen: Vec<usize> = Vec::new();
        for (size, places) in &sheets {
            assert_apart(*size, &places.iter().map(|p| p.1).collect::<Vec<_>>());
            assert!(size.0 <= 4096 && size.1 <= 4096 && size.0 as u64 * size.1 as u64 <= 8_912_896, "{size:?}");
            for (i, at) in places {
                assert_eq!((at[2], at[3]), sizes[*i], "at its full size");
                seen.push(*i);
            }
        }
        seen.sort();
        assert_eq!(seen, (0..sizes.len()).collect::<Vec<_>>(), "each in one place: {sizes:?}");
    }
}

#[test]
fn a_second_video_starts_only_when_one_cant_hold_them() {
    assert_eq!(pack(&[HD, (400, 800), (400, 800), (700, 120)]).len(), 1);
    // (two 4K pictures are more than an encoder takes in one)
    assert_eq!(pack(&[(3840, 2160), (3840, 2160)]).len(), 2);
}

#[test]
fn a_new_overlay_goes_in_empty_room_and_moves_nobody() {
    let (big, small, new) = (Id::new(), Id::new(), Id::new());
    let mut s = sheet(&[(big, HD), (small, (400, 200))]);
    let before = s.places.clone();
    // even with the others long hidden: nothing is lost while there's room
    s.note(&[], 0);
    let (at, lost) = s.take(new, (400, 200), 60_000).expect("room beside or under the small one");
    assert_eq!((at[2], at[3], lost), (400, 200, vec![]));
    for p in before {
        assert_eq!(place_of(&s, p.source), Some(p.at));
    }
    assert_apart(s.size, &s.places.iter().map(|p| p.at).collect::<Vec<_>>());
}

#[test]
fn a_place_is_given_to_another_only_once_its_overlay_hasnt_shown_for_a_while() {
    let (a, b, new) = (Id::new(), Id::new(), Id::new());
    let mut s = sheet(&[(a, HD), (b, HD)]);
    assert!(s.take(new, HD, 60_000).is_none(), "both show");
    s.note(&[b], 10_000);
    s.note(&[b], 12_000);
    assert!(s.take(new, HD, 14_999).is_none(), "a transition may still show it");
    let was = place_of(&s, a).unwrap();
    assert_eq!(s.take(new, HD, 15_000), Some((was, vec![a])), "five seconds after it was last seen");
    assert_eq!((place_of(&s, a), place_of(&s, new)), (None, Some(was)));
    assert!(place_of(&s, b).is_some());
}

#[test]
fn an_overlay_that_comes_back_in_time_keeps_its_place() {
    let (a, b) = (Id::new(), Id::new());
    let mut s = sheet(&[(a, HD), (b, HD)]);
    let was = place_of(&s, a);
    s.note(&[b], 10_000);
    s.note(&[a, b], 13_000);
    s.note(&[b], 20_000);
    assert!(s.take(Id::new(), HD, 24_000).is_none(), "hidden for four seconds, not fourteen");
    assert_eq!(place_of(&s, a), was);
}
