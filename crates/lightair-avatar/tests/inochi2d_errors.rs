//! An Inochi2D puppet Lightair can't read is refused with an error that says why, without a
//! panic: a panic, even one caught, leaves a crash log behind for a mere unreadable file. A
//! program of its own: it watches the whole process for panics.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use lightair_avatar::inochi2d::Puppet;

static PANICS: AtomicUsize = AtomicUsize::new(0);

/// An `.inp` whose only part is a physics node of `model` (as a newer editor might save one),
/// with no textures.
fn puppet_with_physics(model: &str) -> PathBuf {
    let transform = r#"{ "trans": [0, 0, 0], "rot": [0, 0, 0], "scale": [1, 1] }"#;
    let json = format!(
        r#"{{
            "meta": {{ "name": null, "version": "1.0-alpha", "rigger": null, "artist": null, "copyright": null,
                "licenseURL": null, "contact": null, "reference": null, "preservePixels": false }},
            "physics": {{ "pixelsPerMeter": 1000, "gravity": 9.8 }},
            "param": [],
            "nodes": {{ "uuid": 1, "name": "Root", "type": "Node", "enabled": true, "zsort": 0,
                "transform": {transform}, "lockToRoot": false,
                "children": [{{ "uuid": 2, "name": "Hair", "type": "SimplePhysics", "enabled": true, "zsort": 0,
                    "transform": {transform}, "lockToRoot": false,
                    "param": 7, "model_type": "{model}", "map_mode": "AngleLength", "gravity": 1, "length": 100,
                    "frequency": 1, "angle_damping": 0.5, "length_damping": 0.5, "output_scale": [1, 1] }}]
            }}
        }}"#
    );
    let mut inp = b"TRNSRTS\0".to_vec();
    inp.extend((json.len() as u32).to_be_bytes());
    inp.extend(json.as_bytes());
    inp.extend(b"TEX_SECT");
    inp.extend(0u32.to_be_bytes());
    let dir = std::env::temp_dir().join(format!("lightair-inochi2d-errors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{model}.inp"));
    std::fs::write(&path, inp).unwrap();
    path
}

#[test]
fn an_unknown_physics_model_is_an_error_not_a_panic() {
    std::panic::set_hook(Box::new(|_| {
        PANICS.fetch_add(1, Ordering::Relaxed);
    }));
    let known = Puppet::load(&puppet_with_physics("SpringPendulum"));
    let unknown = Puppet::load(&puppet_with_physics("Rope"));
    let _ = std::panic::take_hook();
    // the same puppet with a model Lightair knows loads: only the model is wrong
    assert!(known.is_ok(), "{:?}", known.err());
    let error = unknown.err().expect("a puppet with an unknown physics model loaded").to_string();
    assert!(error.contains("Rope"), "the error names the model: {error}");
    assert_eq!(PANICS.load(Ordering::Relaxed), 0, "loading it panicked: {error}");
    let _ =
        std::fs::remove_dir_all(std::env::temp_dir().join(format!("lightair-inochi2d-errors-{}", std::process::id())));
}
