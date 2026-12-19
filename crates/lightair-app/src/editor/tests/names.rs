//! What undo, redo and the History panel call a change ("Undo: Split “Intro”"), worked out by
//! comparing the project before and after (editor/docked.rs), whichever canvas it was on.

use lightair_render::sequence::{MediaKind, Project};

use super::*;
use crate::editor::Version;
use crate::editor::docked::change_name;
use crate::editor::tools::split_together;

/// The project as an undo step, on `canvas`.
fn version(p: &Project, canvas: Id) -> Version {
    Version {
        media: p.media.clone(),
        proxies: p.proxies,
        canvases: p.canvases.clone(),
        compounds: p.compounds.clone(),
        multicams: p.multicams.clone(),
        variables: p.variables.clone(),
        values: p.values.clone(),
        canvas,
        files: Vec::new(),
    }
}

/// A project whose one canvas has a clip of “Intro” (and its own sound under it, linked).
fn project() -> (Project, Id, Id) {
    let mut p = Project::new("Test", (1920, 1080), 30);
    let intro = medium("Intro", MediaKind::Video, 60_000);
    let s = &mut p.canvases[0].sequence;
    let picture = put(s, PICTURE, intro.id, 0, 0, 4_000);
    let sound = put(s, SOUND, intro.id, 0, 0, 4_000);
    link(s, &[picture, sound]);
    p.media.push(intro);
    (p, picture, sound)
}

#[test]
fn a_split_is_named_for_the_clip_split() {
    let mut p = Project::new("Test", (1920, 1080), 30);
    let intro = medium("Intro", MediaKind::Video, 60_000);
    let clip = put(&mut p.canvases[0].sequence, PICTURE, intro.id, 0, 0, 4_000);
    p.media.push(intro);
    let canvas = p.canvases[0].id;
    let before = version(&p, canvas);

    p.canvases[0].sequence.split(clip, 2_000);

    let name = change_name(&before, &version(&p, canvas));
    assert!(name.contains("Split") && name.contains("Intro"), "{name}");
}

#[test]
fn a_split_of_a_clip_with_its_sound_is_named_a_split() {
    let (mut p, picture, sound) = project();
    let canvas = p.canvases[0].id;
    let before = version(&p, canvas);

    // the Split command with linkage on: the picture and its sound together
    split_together(&mut p.canvases[0].sequence, &[picture, sound], 2_000);

    let name = change_name(&before, &version(&p, canvas));
    assert!(name.contains("Split") && name.contains("Intro"), "{name}");
}

/// Undo goes back to the canvas a step was on, while another canvas shows: the step is named
/// for what changed there.
#[test]
fn a_change_on_a_canvas_not_shown_is_named_for_what_changed_there() {
    let (mut p, ..) = project();
    let first = p.canvases[0].id;
    let mut vertical = lightair_render::sequence::Canvas::new("Vertical", (1080, 1920), 30.0);
    let outro = medium("Outro", MediaKind::Video, 60_000);
    let moved = put(&mut vertical.sequence, PICTURE, outro.id, 0, 0, 3_000);
    let second = vertical.id;
    p.canvases.push(vertical);
    p.media.push(outro);
    let before = version(&p, second);

    p.canvases[1].sequence.move_clip(moved, PICTURE, 5_000);

    // (the first canvas is the one showing now)
    let name = change_name(&before, &version(&p, first));
    assert!(name.contains("Moved") && name.contains("Outro"), "{name}");
}
