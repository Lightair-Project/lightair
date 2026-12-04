//! When a job panics on the engine thread, the app keeps running: the engine says it has
//! stopped (the main window's note), and every call the UI makes still gets an answer, from an
//! empty stand-in, rather than taking the UI thread down with it. A program of its own: the
//! stop is for the whole process.

use lightair_host::engine::{self, Engine, EngineConfig};

#[test]
fn calls_still_answer_after_the_engine_thread_panics() {
    let engine = Engine::start(EngineConfig::default()).expect("the engine starts");
    assert!(!engine::stopped());
    assert_eq!(engine.call(|s| s.outputs.stream_encoder_count()), 0);

    engine.post(|_| panic!("a job that fails on the engine thread"));
    // whether this call was queued before the panic or sent after, it's answered
    let answer = engine.call(|s| (s.outputs.stream_encoder_count(), s.studio_take.is_none()));
    assert_eq!(answer, (0, true), "an empty stand-in answers");
    assert!(engine::stopped(), "the engine says it stopped");

    // and again, now that the stop is known
    assert_eq!(engine.call(|s| s.outputs.stream_encoder_count()), 0);
    engine.post(|s| s.outputs.stop_all_streams());
    drop(engine);
}
