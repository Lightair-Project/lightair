//! The console: what in the show needs attention now, each with its fix. A microphone or
//! camera the show uses that isn't connected (unplugged, renamed, another computer's), a
//! stream, recording, replay buffer or the virtual camera stopped on an error. Shown as a count at the footer's left; the
//! console lists them (shell/console_panel).

use lightair_model::{Command, Id, Workspace, kinds};
use lightair_host::outputs::{OutputKey, OutputState, runtime};

/// The devices connected now: (id, name).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Connected {
    pub mics: Vec<(String, String)>,
    pub cameras: Vec<(String, String)>,
}

impl Connected {
    /// Asks the system. Not on the UI thread, nor the engine's: listing cameras takes a
    /// while (DirectShow: 150–550 ms), and the UI waits on the engine's thread for little things
    /// all the time.
    pub fn now() -> Connected {
        let mics = lightair_host::devices::input_devices().into_iter().map(|d| (d.id, d.name)).collect();
        // (name, id)
        let cameras = lightair_host::kinds::cameras().into_iter().map(|(name, id)| (id, name)).collect();
        Connected { mics, cameras }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Fix {
    /// Point the source at another device (a microphone, or a camera).
    Device { source: Id, camera: bool },
    /// Start the virtual camera again, or set it up (allow it in System Settings, install it).
    VirtualCamera,
    /// Nothing to do here: the message says what happened.
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attention {
    /// Stable, for the UI's ids.
    pub key: String,
    pub title: String,
    pub detail: String,
    pub fix: Fix,
}

/// Whether `kind` is a microphone's (through the OS, or the audio engine's own capture).
pub fn is_mic(kind: &str) -> bool {
    kind == kinds::MIC || kind == kinds::AUDIO_DEVICE
}

/// What a microphone source is called for `device`: System Default for the system's (which
/// follows whatever the OS uses, so it's never missing), else the device's `name`.
pub fn mic_name(device: &str, name: &str) -> String {
    if lightair_host::devices::is_system_default(device) { crate::mixer::SYSTEM_DEFAULT.to_string() } else { name.to_string() }
}

/// Points `source` at another device (`settings`), and names it after the device. The tracks
/// listening to it keep their own names.
pub fn repoint(w: &Workspace, source: Id, settings: serde_json::Value, name: &str) -> Option<Command> {
    let s = w.sources.get(&source)?;
    if s.name == name {
        return Some(Command::SetSourceSettings { source, settings });
    }
    Some(Command::Batch {
        label: "Change device".into(),
        commands: vec![Command::SetSourceSettings { source, settings }, Command::RenameSource { source, name: name.to_string() }],
    })
}

/// The sources that are used: by a track (audio) or an object in some scene.
fn used(w: &Workspace) -> std::collections::HashSet<Id> {
    w.tracks.iter().map(|t| t.source).chain(w.scenes.iter().flat_map(|s| s.objects.iter().filter_map(|o| o.source))).collect()
}

/// What needs attention in `w`, given what's connected (None: not looked yet, no device items).
#[cfg(test)]
pub fn look(w: &Workspace, connected: Option<&Connected>) -> Vec<Attention> {
    let mut out = device_items(w, connected);
    out.extend(output_items(w));
    out
}

/// The used devices that aren't connected (None: not looked yet, none).
pub fn device_items(w: &Workspace, connected: Option<&Connected>) -> Vec<Attention> {
    let mut out = Vec::new();
    if let Some(c) = connected {
        let used = used(w);
        for s in w.sources.values() {
            let device = s.settings["device"].as_str().unwrap_or("");
            if device.is_empty() || !used.contains(&s.id) {
                continue;
            }
            let (missing, camera) = match s.kind.as_str() {
                k if is_mic(k) => (!lightair_host::devices::is_system_default(device) && !c.mics.iter().any(|(id, _)| id == device), false),
                kinds::CAMERA => (!c.cameras.iter().any(|(id, _)| id == device), true),
                _ => continue,
            };
            if missing {
                let what = if camera { "camera" } else { "microphone or audio interface" };
                out.push(Attention {
                    key: format!("device-{}", s.id),
                    title: format!("“{}” isn't connected", s.name),
                    detail: format!("Its {what} is unplugged, off, or on another computer. Plug it in, or use another one."),
                    fix: Fix::Device { source: s.id, camera },
                });
            }
        }
    }
    out
}

/// The outputs stopped on an error.
pub fn output_items(w: &Workspace) -> Vec<Attention> {
    let mut out = Vec::new();
    for d in &w.outputs.destinations {
        let st = runtime().get(OutputKey::Stream(d.id));
        if let OutputState::Failed(why) = &st.state {
            out.push(Attention { key: format!("stream-{}", d.id), title: format!("Streaming to {} stopped", d.name), detail: why.clone(), fix: Fix::None });
        }
        // a backup stream took over: said once it did, until the main stream is carrying it again
        if let lightair_host::outputs::BackupState::OnBackup { down_s, .. } = st.backup
            && st.state.is_running()
        {
            out.push(Attention {
                key: format!("failover-{}", d.id),
                title: format!("{} switched to its backup", d.name),
                detail: format!("The main stream stopped for {down_s} s. Viewers kept watching."),
                fix: Fix::None,
            });
        }
    }
    // a canvas's name only when there are several
    let named = |what: &str, canvas: &lightair_model::Canvas| {
        if w.canvases.len() > 1 { format!("{what} ({})", canvas.name) } else { what.to_string() }
    };
    for canvas in &w.canvases {
        if let OutputState::Failed(why) = &runtime().get(OutputKey::Recording(canvas.id)).state {
            out.push(Attention {
                key: format!("recording-{}", canvas.id),
                title: format!("{} stopped", named("Recording", canvas)),
                detail: why.clone(),
                fix: Fix::None,
            });
        }
        if let OutputState::Failed(why) = &runtime().get(OutputKey::Clips(canvas.id)).state {
            out.push(Attention {
                key: format!("clips-{}", canvas.id),
                title: format!("{} stopped", named("Clips", canvas)),
                detail: why.clone(),
                fix: Fix::None,
            });
        }
    }
    if let OutputState::Failed(why) = &runtime().get(OutputKey::VirtualCamera).state {
        out.push(Attention {
            key: "virtual-camera".into(),
            title: "The virtual camera isn't on".into(),
            detail: why.clone(),
            fix: Fix::VirtualCamera,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lightair_model::Source;
    use std::sync::Arc;

    #[test]
    fn a_used_device_thats_gone_needs_attention() {
        let mut w = Workspace::new("Show");
        let source = |name: &str, kind: &str, device: &str| Source { id: Id::new(), name: name.into(), kind: kind.into(), settings: serde_json::json!({"device": device}), effects: vec![] };
        let mic = source("RGBMIC-USB audio", kinds::MIC, "usb:2");
        let spare = source("Old cam", kinds::CAMERA, "cam:9");
        w.sources.insert(mic.id, Arc::new(mic.clone()));
        w.sources.insert(spare.id, Arc::new(spare));
        w.tracks.push(Arc::new(lightair_model::Track::new("Mic", mic.id)));
        let gone = Connected { mics: vec![("builtin".into(), "MacBook Mic".into())], cameras: vec![] };
        let found = look(&w, Some(&gone));
        // the unused camera isn't listed
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].fix, Fix::Device { source: mic.id, camera: false });
        assert!(found[0].title.contains("RGBMIC-USB audio"));
        // replacing it renames the source after the device; the track keeps its name
        let Some(Command::Batch { commands, .. }) = repoint(&w, mic.id, serde_json::json!({"device": ""}), &mic_name("", "x")) else { panic!() };
        assert!(commands.contains(&Command::RenameSource { source: mic.id, name: crate::mixer::SYSTEM_DEFAULT.into() }));
        assert!(!commands.iter().any(|c| matches!(c, Command::UpdateTrack { .. })));
        let back = Connected { mics: vec![("usb:2".into(), "RGBMIC".into())], cameras: vec![] };
        assert!(look(&w, Some(&back)).is_empty());
    }
}
