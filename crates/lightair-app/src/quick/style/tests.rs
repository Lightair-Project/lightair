//! The finished look on a quick recording: the picture whole inside the canvas it was recorded for, its
//! zooms still on what was clicked.

use lightair_render::edit::Zoom;
use lightair_render::take_screen::TakeScreen;

use super::*;

#[test]
fn the_look_leaves_the_canvas_the_pictures_own_pixels_and_what_the_zooms_look_at() {
    let display = (3024, 1964);
    // a whole display; a window with a camera, in the middle of its display's canvas at its own size
    for (what, size) in [("a display", display), ("a window with a camera", (1400, 880))] {
        let mut p = Project::new("Quick", display, 60);
        let mut medium: Media = serde_json::from_value(serde_json::json!({
            "id": Id::new(), "name": "Screen", "kind": "video", "path": "/nowhere/screen.mp4",
            "duration_ms": 5_000, "width": size.0, "height": size.1,
        }))
        .unwrap();
        let look = Some(ScreenZoomPointer::default());
        medium.screen = Some(Box::new(TakeScreen::new(Id::new(), Id::new(), 0, look)));
        let mut clip = Clip::new(medium.id, 0, 5_000);
        clip.transform.scale = size.0 as f32 / fitted(&medium, display).0;
        // clicked here on the picture
        let clicked = (0.4, 0.6);
        let on = p.first().point_of(&clip, &medium, clicked, 0);
        let id = clip.id;
        p.media.push(medium);
        let seq = &mut p.canvases[0].sequence;
        seq.zooms = vec![Zoom::new(1_000, 2_000, 1.3, Focus::Point { x: on.0, y: on.1 })];
        seq.tracks.iter_mut().find(|t| t.kind == TrackKind::Video).unwrap().clips.push(clip);

        Style::default().put_on(&mut p.first_mut());

        let seq = p.first();
        assert_eq!(seq.size, display, "{what}");
        let (clip, medium) = (seq.clip(id).unwrap(), &p.media[0]);
        let corner = |at: (f32, f32)| {
            let (x, y) = seq.point_of(clip, medium, at, 0);
            (x * display.0 as f32, y * display.1 as f32)
        };
        let ((x0, y0), (x1, y1)) = (corner((0.0, 0.0)), corner((1.0, 1.0)));
        let inside = x0 > 50.0 && y0 > 50.0 && x1 < display.0 as f32 - 50.0 && y1 < display.1 as f32 - 50.0;
        assert!(inside, "{what}: room all round it, {:?}", (x0, y0, x1, y1));
        if size != display {
            assert!((x1 - x0 - 1400.0).abs() < 3.0 && (y1 - y0 - 880.0).abs() < 3.0, "{what}: {}×{}", x1 - x0, y1 - y0);
        }
        let Focus::Point { x, y } = seq.zooms[0].focus else { panic!("{what}: it follows the pointer") };
        let now = seq.point_on(clip, medium, (x, y), 1_000);
        assert!((now.0 - clicked.0).abs() < 0.005 && (now.1 - clicked.1).abs() < 0.005, "{what}: {now:?}");
    }
}
