//! What a raw take is told of the show as it was drawn: which stretches every file missed, and a
//! pointer that faded away. (What the compositor says is kept once for the whole process, so these take
//! turns.)

use super::*;
use crate::show::{PointerDrawn, ScreenDrawn};

static TURN: Mutex<()> = Mutex::new(());

const MS: i64 = 1_000_000;
const FRAME: i64 = 20 * MS;

fn nothing_drawn() -> Arc<Drawn> {
    let at = std::time::Instant::now();
    Arc::new(Drawn { at, size: (1920, 1080), screens: Vec::new(), shrunk: Vec::new(), captured: Vec::new() })
}

#[test]
fn a_stall_is_when_every_file_missed_pictures_not_when_one_screen_stood_still() {
    let _turn = TURN.lock();
    let (canvas, screen, camera) = (Id::new(), Id::new(), Id::new());
    // which stop from 2.0 to 2.6 s: the program, the captures' pictures, the screen's file, the camera's
    let cases = [
        ("nothing moved on the screen", [false, true, true, false], None),
        ("the compositor stood still", [true, true, true, true], Some("compositor")),
        ("the encoders took no pictures", [false, false, true, true], Some("encoders")),
        ("no pictures came", [false, true, true, true], Some("captures")),
    ];
    for (what, [program, captures, screen_file, camera_file], waited) in cases {
        start(canvas);
        for at in (0..200).map(|n| n * FRAME) {
            let gone = 2_000 * MS < at && at < 2_600 * MS;
            if !(gone && program) {
                handed(canvas, at, &nothing_drawn());
            }
            for (source, file) in [(screen, screen_file), (camera, camera_file)] {
                if !(gone && captures && file) {
                    arrived(source, at);
                }
                if !(gone && file) {
                    placed(source, at, at);
                }
            }
        }
        let mut keeper = Keeper::new((50, 1));
        keeper.take(true);
        stop();
        let told: Vec<_> = keeper.stalls.iter().map(|s| (s.at_ns / MS, s.len_ns / MS, s.waited)).collect();
        assert_eq!(told, waited.map(|w| (2_000, 600, w)).into_iter().collect::<Vec<_>>(), "{what}");
    }
}

#[test]
fn a_pointer_that_faded_away_is_told_as_unseen_where_it_was() {
    let _turn = TURN.lock();
    let (canvas, object) = (Id::new(), Id::new());
    let drawn = |pointer: Option<PointerDrawn>| {
        let screen = ScreenDrawn { object, source: Id::new(), on_air: true, view: (0.0, 0.0, 1.0, 1.0), pointer };
        Arc::new(Drawn { screens: vec![screen], ..(*nothing_drawn()).clone() })
    };
    let there = PointerDrawn { at: (0.3, 0.7), opacity: 1.0, tilt: 0.0, shape: 0, picture: None };
    start(canvas);
    for (n, pointer) in [None, Some(there), None].into_iter().enumerate() {
        handed(canvas, n as i64 * FRAME, &drawn(pointer));
    }
    let frames = Keeper::new((50, 1)).take(true);
    stop();
    let told: Vec<_> = frames.iter().map(|(_, f)| f.screens[0].pointer.map(|p| (p.at, p.opacity))).collect();
    // (none said would leave the Editor to draw its own: only before it was ever seen)
    assert_eq!(told, [None, Some(((0.3, 0.7), 1.0)), Some(((0.3, 0.7), 0.0))]);
}
