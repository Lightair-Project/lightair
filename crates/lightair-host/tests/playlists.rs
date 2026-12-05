//! A media source's playlist: its files play in turn, each one's end moves on to the next, and
//! the end of the last stops it or goes round again as `looping` says.

use lightair_host::playlists::Order;
use serde_json::json;

fn playing(order: &Order) -> String {
    order.file().cloned().unwrap_or_default()
}

#[test]
fn a_playlist_moves_to_its_next_file_when_one_ends_and_stops_after_the_last_unless_it_loops() {
    let files = json!(["a.mp4", "", "b.webm", "c.mov"]);
    let mut once = Order::of(&json!({ "playlist": files, "looping": false })).unwrap();
    assert_eq!(once.now(), Some((1, 3, "a.mp4".into())), "an empty entry is no file");
    assert!(once.ended());
    assert_eq!(playing(&once), "b.webm");
    assert!(once.ended());
    assert_eq!(playing(&once), "c.mov");
    assert!(!once.ended(), "the last file's end ends the playlist");
    assert_eq!(playing(&once), "c.mov", "and it stays on it");

    let mut round = Order::of(&json!({ "playlist": files, "looping": true })).unwrap();
    for want in ["b.webm", "c.mov", "a.mp4", "b.webm"] {
        assert!(round.ended());
        assert_eq!(playing(&round), want);
    }
}

#[test]
fn skipping_moves_by_files_and_wraps_both_ways() {
    let mut order = Order::of(&json!({ "playlist": ["a", "b", "c"] })).unwrap();
    order.skip(-1);
    assert_eq!(order.now(), Some((3, 3, "c".into())));
    order.skip(2);
    assert_eq!(order.now(), Some((2, 3, "b".into())));
    assert!(Order::of(&json!({ "playlist": [""] })).is_none(), "no files, no playlist");
}
