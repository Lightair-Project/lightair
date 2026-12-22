//! A quick recording's files leave its pauses out, each moment in the same place in all of them.

use super::*;

const MS: i64 = 1_000_000;

#[test]
fn what_comes_after_a_pause_goes_on_where_the_files_were_and_one_ended_while_paused_ends_there() {
    let clock = FileClock::default();
    let at = |ms: i64| clock.at(ms * MS);
    assert_eq!(at(900), At::Before);
    clock.start(1_000 * MS);
    clock.pause(3_000 * MS);
    clock.resume(4_500 * MS);
    clock.pause(6_000 * MS);
    clock.end(9_000 * MS);
    assert_eq!([at(999), at(1_000), at(2_900)], [At::Before, At::In(0), At::In(1_900 * MS)]);
    assert_eq!(at(3_700), At::Paused(2_000 * MS));
    assert_eq!([at(4_500), at(5_900)], [At::In(2_000 * MS), At::In(3_400 * MS)]);
    assert_eq!(at(6_000), At::After, "it was paused when it ended");
    assert_eq!(clock.length(20_000 * MS), 3_500 * MS);
    // a stretch of sound across it all, as its file takes it
    let kept = clock.recorded(0, 20_000 * MS);
    assert_eq!(kept, [(1_000 * MS, 3_000 * MS), (4_500 * MS, 6_000 * MS)]);
}
