//! Record (docs/plans/raw-recording.md, "One Record, with a Raw switch"): the finished video of each
//! chosen canvas and, with Raw on, every part of it on its own for the Editor
//! (`lightair_host::studio_take`). One start, one stop, one pause and one clock for all of it, and one
//! Library entry. When one side can't be recorded the other goes on, and the person is told what's
//! missing.

use super::*;

/// What the parts of a recording need before their first picture.
pub(super) struct Parts {
    pub folder: PathBuf,
    pub timeline: lightair_store::raw_timeline::TimelineRecorder,
    pub cuts: lightair_store::privacy_cuts::CutsRecorder,
    /// The widgets kept as data, and the ones that can't be (`StudioTakeRun::widgets`).
    pub widgets: HashMap<Id, Option<String>>,
    pub data: Vec<(Arc<lightair_model::Source>, String, WidgetData)>,
    pub wants: Vec<lightair_host::studio_take::Want>,
}

/// A sound file as the engine names it: whose sound, what that is, its strip's settings.
type SoundFile = (PathBuf, String, &'static str, Option<serde_json::Value>);

/// What the engine started.
#[derive(Default)]
pub(super) struct Began {
    /// When it all begins.
    at: Option<std::time::Instant>,
    tracks: Vec<lightair_host::studio_take::Track>,
    /// The parts that couldn't be recorded, and why.
    failed: Vec<(String, String)>,
    sound: Option<Result<Vec<SoundFile>, String>>,
}

/// Whether what [`Studio::begin`] asked for tells what began.
enum Begins {
    /// Nothing more to know.
    Now,
    /// Once the engine has started it all.
    Soon(std::sync::mpsc::Receiver<Began>),
}

/// A recording between Record and the engine having started it: what the rest is made from.
pub(super) struct Starting {
    workspace: Arc<Workspace>,
    settings: lightair_model::RecordingSettings,
    base: String,
    title: String,
    videos: Vec<(Option<String>, RecordingConfig)>,
    parts: Option<Parts>,
    /// What's known not to be recorded.
    missing: Vec<String>,
}

/// `why` as the end of a sentence.
fn sentence(why: &str) -> String {
    let why = ["The recording stopped: ", "The recording couldn't start: "].iter().find_map(|p| why.strip_prefix(p)).unwrap_or(why);
    format!("{}.", why.trim().trim_end_matches('.'))
}

/// "“Camera”", "“Camera” and “Chat”", "“Camera”, “Chat” and 2 more".
fn named(names: &[&str]) -> String {
    let q = |n: &str| format!("“{n}”");
    match names {
        [] => String::new(),
        [a] => q(a),
        [a, b] => format!("{} and {}", q(a), q(b)),
        [a, b, c] => format!("{}, {} and {}", q(a), q(b), q(c)),
        [a, b, more @ ..] => format!("{}, {} and {} more", q(a), q(b), more.len()),
    }
}

/// What to say of parts that aren't recorded (each its name and why), when anything else is.
pub(super) fn parts_missing(failed: &[(String, String)]) -> Option<String> {
    let (_, why) = failed.first()?;
    let names: Vec<&str> = failed.iter().map(|(n, _)| n.as_str()).collect();
    let verb = if names.len() == 1 { "isn't" } else { "aren't" };
    Some(format!("{} {verb} being kept on {} own: {}", named(&names), if names.len() == 1 { "its" } else { "their" }, sentence(why)))
}

impl Studio {
    /// Record, or stop what's recording: the videos and, with Raw on, their parts.
    pub fn toggle_recording(&mut self, cx: &mut Context<Self>) {
        // (one that's starting has started before it's stopped)
        self.settle_start(true);
        // (one that ended a moment ago goes into the Library before another begins)
        self.tell_failures(cx);
        self.track_recording();
        self.track_studio_take();
        if self.is_recording() {
            self.stop_recording(cx);
        } else if self.studio_take.is_some() {
            self.issue = Some("The last recording is still being saved. Try again in a moment.".into());
            cx.notify();
        } else {
            self.start_recording(cx);
        }
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        let taking = self.is_taking();
        let status = runtime().recording();
        let show = show_guests(self.workspace());
        if let Some(p) = &mut self.pending {
            p.stopped = true;
            if let OutputState::Active { since } | OutputState::Reconnecting { since } = status.state {
                p.item.duration_ms = Some(status.recorded(since).as_millis() as u64);
            }
            // its remote guests, whose own recordings arrive beside it (guests/): who they were (with its
            // parts kept, they're with those)
            if !taking
                && let Some(folder) = p.item.files.first().map(|f| f.path.with_extension(""))
                && folder.join("guests").is_dir()
            {
                let (started, len) = (p.item.started_ms, p.item.duration_ms.unwrap_or(0));
                let rec = format!("rec-{started}");
                std::thread::spawn(move || {
                    let _ = lightair_store::raw_guests::write_meta(&folder, started, len, &rec, &show);
                });
            }
        }
        lightair_host::outputs::mark_recordings_stopping();
        if taking {
            self.stop_studio_take(cx);
        } else {
            self.engine.post(|s| s.outputs.stop_recording());
            self.finish_multitrack(cx);
        }
    }

    fn start_recording(&mut self, cx: &mut Context<Self>) {
        // widgets' placeholders (samples shown while setting them up) aren't recorded
        if let Some(w) = &self.widgets {
            w.clear_placeholders();
        }
        let workspace = self.workspace().clone();
        let settings = workspace.outputs.recording.clone();
        let now = chrono::Local::now();
        let base = format!("Lightair {}", now.format("%Y-%m-%d %H-%M-%S"));
        let title = format!("{} · {}", workspace.name, now.format("%-d %b, %H:%M"));
        // Make the journal durable before outputs start (docs/14, "Saving, autosave & recovery").
        self.flush();
        let mut missing: Vec<String> = Vec::new();
        let parts = match settings.raw.then(|| self.prepare_parts(&workspace)) {
            Some(Ok(parts)) => Some(parts),
            Some(Err(why)) => {
                missing.push(format!("Raw isn't on for this recording: {}", sentence(&why)));
                None
            }
            None => None,
        };
        let videos = if settings.audio_only { Vec::new() } else { self.videos_to_record(&workspace, &base) };
        // The sound files, one set only. Raw: with the parts, each strip whose raw REC is lit and the
        // master. Else beside the video (which has the master inside), each strip whose REC is lit and,
        // sound only, the master.
        let lit = workspace.tracks.iter().any(|t| t.record)
            || workspace.audio.buses.iter().any(|b| b.record)
            || workspace.audio.mixes.iter().any(|m| m.record);
        let sound = match &parts {
            Some(p) => Some((p.folder.clone(), "Audio".to_string(), true, true)),
            None if lit || settings.audio_only => {
                Some((self.recording_folder(), base.clone(), false, settings.audio_only))
            }
            None => None,
        };
        let mut parts = parts;
        let began = self.begin(&workspace, parts.as_mut(), videos.iter().map(|v| v.1.clone()).collect(), sound, cx);
        let start = Starting { workspace, settings, base, title, videos, parts, missing };
        match began {
            Begins::Now => self.started(start, Began::default()),
            // (the encoders and the files open on the engine's thread, which takes a moment)
            Begins::Soon(rx) => self.starting = Some((start, rx)),
        }
        cx.notify();
    }

    /// A recording that was starting has started: everything that follows its files begins, and its
    /// Library entry is made. Before anything else is asked of the recording (`wait`: now, for as long as
    /// that takes), and when the engine says so.
    pub(super) fn settle_start(&mut self, wait: bool) {
        let Some((_, rx)) = &self.starting else { return };
        let began = match wait {
            true => rx.recv().unwrap_or_default(),
            false => match rx.try_recv() {
                Ok(began) => began,
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Began::default(),
            },
        };
        let Some((start, _)) = self.starting.take() else { return };
        self.started(start, began);
        // (what changed on air meanwhile)
        self.note_take();
    }

    fn started(&mut self, start: Starting, began: Began) {
        let Starting { workspace, settings, base, title, videos, parts, mut missing } = start;
        missing.extend(parts_missing(&began.failed));
        let mut files = Vec::new();
        match began.sound {
            Some(Ok(f)) => files = f.into_iter().map(|(f, n, role, s)| (f, n, role, fresh_plugin_states(s))).collect(),
            Some(Err(e)) => missing.push(format!("The sound files didn't start: {}", sentence(&e))),
            None => {}
        }
        let multitrack = parts.is_none() && !files.is_empty();
        if multitrack {
            let named = std::mem::take(&mut files).into_iter().map(|(f, name, _, strip)| (f, name, strip)).collect();
            self.multitrack_files = Some((base.clone(), named));
        }
        // its Library entry: the parts' when they're kept (the videos join it), else the videos'
        if let Some(dir) = self.workspace_dir()
            && (parts.is_none() || !videos.is_empty())
        {
            let kind = if settings.audio_only { Kind::Multitrack } else { Kind::Recording };
            let files = videos
                .iter()
                .map(|(label, cfg)| ItemFile { canvas: label.clone(), ..ItemFile::new(cfg.path.clone()) })
                .collect();
            let mut item = Item::new(kind, title.clone(), files, chrono::Utc::now().timestamp_millis());
            let thumbnail_due = (parts.is_none() && !settings.audio_only).then(|| {
                item.thumbnail = Some(recordings::thumbnails_dir(&dir).join(format!("{}.png", item.id)));
                std::time::Instant::now() + std::time::Duration::from_secs(3)
            });
            let first = item.files.first().map(|f| f.path.clone());
            let moments =
                first.is_some().then(|| crate::moments_log::MomentsRecorder::start(first.as_deref(), &self.chat));
            self.pending = Some(Pending {
                workspace: dir.clone(),
                item: item.clone(),
                canvases: videos.iter().map(|(label, cfg)| (cfg.canvas, label.clone())).collect(),
                stopped: false,
                multitrack,
                thumbnail_due,
                moments,
                raw: parts.is_some(),
                failed: Vec::new(),
                began: HashMap::new(),
            });
            if parts.is_none() && !settings.audio_only {
                self.index_add(&dir, item);
            }
        }
        if let Some(parts) = parts {
            let title = lightair_model::secrets::name(&title);
            self.keep_parts(&workspace, parts, began.at, began.tracks, files, title);
        }
        if !missing.is_empty() {
            let text = missing.join(" ");
            tracing::warn!(%text, "recording: not everything started");
            self.set_notice(text, true, None);
        }
    }

    /// The video of every chosen canvas, each to its own file; with several, the canvas's name (given
    /// with it) tells them apart ("Lightair 2026-11-12 10-00-00 Vertical.mp4").
    fn videos_to_record(&self, workspace: &Workspace, base: &str) -> Vec<(Option<String>, RecordingConfig)> {
        let settings = &workspace.outputs.recording;
        let container = match settings.container.as_str() {
            "mkv" => Container::Mkv,
            "mov" => Container::Mov,
            _ => Container::HybridMp4,
        };
        let targets = settings.targets(workspace);
        let several = targets.len() > 1;
        let shapes = targets.into_iter().filter_map(|c| workspace.canvas(c));
        shapes
            .map(|shape| {
                let label = several.then(|| shape.name.clone());
                let name = match &label {
                    Some(l) => format!("{base} {}.{}", lightair_model::file_safe(l), container.extension()),
                    None => format!("{base}.{}", container.extension()),
                };
                let cfg = RecordingConfig {
                    canvas: shape.id,
                    path: self.recording_folder().join(name),
                    label: label.clone(),
                    split_minutes: settings.split_minutes,
                    split_gb: settings.split_gb,
                    container,
                    encoders: crate::encoding::for_recording(&self.engine.capabilities.encoders, settings, shape),
                    // the mixer hands its first five mixes over as 1-5, in mixer order
                    extra_mixes: settings
                        .file_mixes
                        .iter()
                        .filter_map(|m| crate::encoding::output_mix(workspace, *m))
                        .collect(),
                    sound: true,
                };
                (label, cfg)
            })
            .collect()
    }

    /// Starts the parts, the videos and the sound files so that all of them begin at one moment: each
    /// encoder runs before any writes, and every file begins with its first picture (or sound) from
    /// then on.
    fn begin(
        &self,
        workspace: &Arc<Workspace>,
        parts: Option<&mut Parts>,
        videos: Vec<RecordingConfig>,
        sound: Option<(PathBuf, String, bool, bool)>,
        cx: &mut Context<Self>,
    ) -> Begins {
        for cfg in &videos {
            lightair_host::outputs::mark_starting(OutputKey::Recording(cfg.canvas));
        }
        let start_videos = move |s: &mut lightair_host::engine::EngineState| {
            for cfg in &videos {
                let video = s.reconciler.canvas_video(cfg.canvas);
                if let Err(e) = s.outputs.start_recording(cfg, video) {
                    tracing::error!(%e, "recording failed to start");
                    lightair_host::outputs::mark_failed(OutputKey::Recording(cfg.canvas), &e);
                }
            }
        };
        if parts.is_none() && sound.is_none() {
            self.engine.post(start_videos);
            return Begins::Now;
        }
        let shape = workspace.primary_canvas();
        let (canvas, fps) = (shape.id, (shape.fps_num, shape.fps_den));
        let caps = self.engine.capabilities.encoders.clone();
        let parts = parts.map(|p| (p.folder.clone(), std::mem::take(&mut p.wants)));
        let workspace = workspace.clone();
        let begin = move |s: &mut lightair_host::engine::EngineState| {
            let mut began = Began::default();
            #[cfg(any(target_os = "macos", windows))]
            let held = lightair_host::own_outputs::hold();
            if let Some((folder, wants)) = parts {
                let mut take = lightair_host::studio_take::StudioTake::new(&folder, canvas, fps, &caps);
                if let Err(e) = take.add(wants, 0, false, &mut s.outputs) {
                    take.failed.push(("Everything on air".into(), e));
                }
                (began.tracks, began.failed) = (take.tracks.clone(), std::mem::take(&mut take.failed));
                s.studio_take = Some(take);
            }
            start_videos(s);
            #[cfg(any(target_os = "macos", windows))]
            let at = lightair_host::clock::now_ns() as i64 + lightair_host::own_outputs::Held::AHEAD_NS;
            #[cfg(any(target_os = "macos", windows))]
            lightair_host::audio_host::begin_multitrack_at(at as u64);
            began.sound = sound
                .map(|(folder, base, raw, master)| s.reconciler.start_multitrack(&workspace, &folder, &base, raw, master));
            #[cfg(any(target_os = "macos", windows))]
            {
                held.begin(at);
                began.at = Some(lightair_host::clock::instant_of(at));
            }
            began
        };
        Begins::Soon(self.ask_engine(begin, |this, _| this.settle_start(false), cx))
    }

    /// The folder the parts go in, with what's on air now noted in it.
    fn prepare_parts(&mut self, workspace: &Arc<Workspace>) -> Result<Parts, String> {
        let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
        let folder = self.recording_folder().join(format!("Raw {stamp}.{}", recordings::RAW_EXT));
        // every object on air, and when: its pictures copied into the folder as it begins
        std::fs::create_dir_all(&folder).map_err(|e| format!("its folder can't be made ({e})"))?;
        let mut timeline = lightair_store::raw_timeline::TimelineRecorder::new(workspace, &folder);
        // (a privacy cut on already covers it from its start: said before anything is recorded)
        let mut cuts = lightair_store::privacy_cuts::CutsRecorder::new(&folder);
        let cut = lightair_host::program::privacy::get();
        if let Err(e) = cuts.note(cut.map(|c| c.slate), workspace, 0) {
            let _ = std::fs::remove_dir_all(&folder);
            return Err(format!("the privacy cut can't be kept in it ({e})"));
        }
        // the widgets that are kept as data, with no picture (their recording starts with the take)
        let mut data = Vec::new();
        let mut widgets = HashMap::new();
        for (source, name) in take_showing(workspace, &cuts) {
            let Some(kept) = widget_data(&source) else { continue };
            match kept.and_then(|k| self.widgets.is_some().then_some(k).ok_or("Lightair's widgets aren't running".into())) {
                Ok(k) => {
                    timeline.kept_as_data(source.id, widget_folder(source.id), k.effects.clone());
                    cuts.kept_as_data(source.id, widget_folder(source.id), k.effects.clone());
                    widgets.insert(source.id, Some(k.id.clone()));
                    data.push((source, name, k));
                }
                Err(why) => {
                    cuts.kept_as_picture(source.id, name.clone(), why.clone());
                    timeline.kept_as_picture(source.id, name, why);
                    widgets.insert(source.id, None);
                }
            }
        }
        timeline.note(workspace, 0);
        cuts.changed(workspace, 0);
        if timeline.is_empty() && workspace.tracks.is_empty() {
            let _ = std::fs::remove_dir_all(&folder);
            return Err("nothing is on air and the mixer has no sound".into());
        }
        let wants = take_wants(workspace, &timeline, &cuts);
        Ok(Parts { folder, timeline, cuts, widgets, data, wants })
    }

    /// What to say, once a recording, when its parts go on keeping fewer pictures (the full rate was tried
    /// again meanwhile): the media engine
    /// can't take everything, and what's live and the finished video go first.
    fn parts_keep_fewer(&mut self) -> Option<String> {
        // (counted, not worked out: what the file really gets)
        #[cfg(any(target_os = "macos", windows))]
        let kept = lightair_host::own_outputs::parts_keep_fewer();
        #[cfg(not(any(target_os = "macos", windows)))]
        let kept: Option<f64> = None;
        let live = runtime().any_stream_running();
        let t = self.studio_take.as_mut().filter(|t| !t.stopping)?;
        let Some(fps) = kept else {
            t.fewer.0 = None;
            return None;
        };
        let since = *t.fewer.0.get_or_insert_with(std::time::Instant::now);
        if t.fewer.1 || since.elapsed() < std::time::Duration::from_secs(15) {
            return None;
        }
        t.fewer.1 = true;
        let whole = if live { "the stream and the video lose" } else { "the finished video loses" };
        Some(format!("Some parts are kept at only {fps:.0} pictures a second, so {whole} none: this computer can't encode more."))
    }

    /// Tells the person when a video or a part stops being recorded, once each; what else records goes
    /// on. A recording none of whose files goes on has ended.
    pub(super) fn tell_failures(&mut self, cx: &mut Context<Self>) {
        let failed = |key: Id| match runtime().get(OutputKey::Recording(key)).state {
            OutputState::Failed(why) => Some(why),
            _ => None,
        };
        let mut lost: Vec<(String, String)> = Vec::new();
        if let Some(t) = self.studio_take.as_mut().filter(|t| !t.stopping) {
            for k in &t.tracks {
                if let Some(why) = failed(k.key)
                    && !t.failed.contains(&(k.key, k.source))
                {
                    t.failed.push((k.key, k.source));
                    lost.push((k.name.clone(), why));
                }
            }
        }
        // (everything on its way to one full disk fails at once: one message)
        let parts_go_on = self.studio_take.as_ref().is_some_and(|t| {
            !t.stopping && (t.tracks.is_empty() || t.tracks.iter().any(|k| !t.failed.contains(&(k.key, k.source))))
        });
        let (mut said, mut ended) = (Vec::new(), false);
        if let Some(p) = self.pending.as_mut().filter(|p| !p.stopped) {
            let new: Vec<(Option<String>, String)> = p
                .canvases
                .iter()
                .filter(|(c, _)| !p.failed.contains(c))
                .filter_map(|(c, label)| Some((label.clone(), failed(*c)?)))
                .collect();
            p.failed.extend(p.canvases.iter().map(|(c, _)| *c).filter(|c| failed(*c).is_some()));
            p.failed.dedup();
            let all = !p.canvases.is_empty() && p.canvases.iter().all(|(c, _)| p.failed.contains(c));
            if let Some((label, why)) = new.first() {
                // (what goes on comes first: the status line may cut the end)
                let what = label.as_ref().filter(|_| !all).map_or("the video".into(), |l| format!("the {l} video"));
                said.push(match (all, p.raw && parts_go_on, p.multitrack) {
                    (true, false, false) => format!("The recording stopped: {}", sentence(why)),
                    (true, true, _) => format!("Only the parts are recording, not {what}: {}", sentence(why)),
                    (true, _, true) => format!("Only the sound files are recording, not {what}: {}", sentence(why)),
                    (false, ..) => format!("Everything but {what} is recording: {}", sentence(why)),
                });
            }
            // (with the sound files going on, it ends when they're stopped)
            if all && !p.multitrack {
                p.stopped = true;
                ended = p.raw && !parts_go_on;
            }
        }
        said.extend(parts_missing(&lost));
        let fewer = self.parts_keep_fewer().filter(|_| said.is_empty());
        if let Some(text) = fewer {
            tracing::info!(%text, "recording: the parts keep fewer pictures");
            self.set_notice(text, false, None);
            cx.notify();
        }
        if !said.is_empty() {
            let text = said.join(" ");
            tracing::warn!(%text, "recording: something isn't recorded any more");
            self.set_notice(text, true, None);
            cx.notify();
        }
        if ended && self.is_taking() {
            self.stop_studio_take(cx);
        }
    }
}
