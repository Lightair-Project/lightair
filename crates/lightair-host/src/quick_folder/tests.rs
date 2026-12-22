//! A quick recording's canvas: what's recorded in its own pixels, or its display's with a camera.

use lightair_capture::screen::Area;

use super::*;

#[test]
fn the_canvas_is_whats_recorded_or_with_a_camera_its_whole_display() {
    let screen = (3024, 1964);
    let display = Target::Display("1".into());
    let area = Target::Area(Area { display: "1".into(), x: 100, y: 100, width: 1320, height: 800 });
    // (what, its size, with a camera, the canvas, where the picture is on it)
    let cases = [
        (&display, screen, false, screen, [0.0, 0.0, 3024.0, 1964.0]),
        (&display, screen, true, screen, [0.0, 0.0, 3024.0, 1964.0]),
        (&Target::Window(7), (1400, 880), false, (1400, 880), [0.0, 0.0, 1400.0, 880.0]),
        (&Target::Window(7), (1400, 880), true, screen, [812.0, 542.0, 1400.0, 880.0]),
        (&area, (1320, 800), false, (1320, 800), [0.0, 0.0, 1320.0, 800.0]),
        (&area, (1320, 800), true, screen, [852.0, 582.0, 1320.0, 800.0]),
    ];
    for (target, size, camera, canvas, place) in cases {
        let look = ScreenZoomPointer::default();
        let camera = camera.then(|| ("cam".to_string(), Bubble::default(), Vec::new()));
        let with = camera.is_some();
        let d = document(&Made { target, size, display: Some(screen), fps: 60, look: &look, camera });
        let c = d.workspace.primary_canvas();
        assert_eq!((c.width, c.height), canvas, "{target:?}, camera: {with}");
        let l = d.workspace.scenes[0].object(d.object).unwrap().layouts[&c.id];
        assert_eq!([l.x, l.y, l.width, l.height], place, "{target:?}, camera: {with}");
    }
}
