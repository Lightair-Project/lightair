//! The Editor's speed of work (docs/plans/video-editor.md, phase 5): proxies for large videos,
//! made one at a time on a thread, and filmstrips on video clips.

use super::*;

impl EditSession {
    /// The next proxy the project wants, made on a thread (one at a time).
    pub(super) fn make_proxies(&mut self, cx: &mut Context<Self>) {
        if self.proxying.is_some() || self.proxy_q.halted {
            return;
        }
        let Some(m) = self.project.as_ref().and_then(|p| p.proxies_missing().into_iter().next()) else { return };
        if self.proxy_failed.contains(&m.path) {
            return;
        }
        self.proxying = Some((m.name.clone().into(), 0.0));
        let tx = self.tx.clone();
        let stop = self.proxy_q.stop.clone();
        std::thread::spawn(move || {
            let progress = tx.clone();
            let ok = |f: f32| progress.send(Done::ProxyProgress(f)).is_ok() && !stop.load(std::sync::atomic::Ordering::Relaxed);
            let r = match m.proxy_choice() {
                // one asked for in Media › Proxies…: its size and format
                Some(c) => lightair_render::proxy::make_proxy_as(&m.path, &m.proxy_path(), m.duration_ms, c, ok),
                None => lightair_render::proxy::make_proxy(&m.path, &m.proxy_path(), m.duration_ms, ok),
            }
            .map_err(|e| e.to_string());
            let _ = tx.send(Done::Proxied(m.path.clone(), r));
        });
        cx.notify();
    }

    pub(super) fn take_proxy(&mut self, file: PathBuf, r: Result<(), String>, cx: &mut Context<Self>) {
        self.proxies_made.set(None);
        let name = self.proxying.take().map(|p| p.0).unwrap_or_default();
        self.proxy_counted();
        match r {
            // stopped from the strip: not a failure
            Err(_) if self.proxy_q.halted => {}
            Ok(()) => {
                // the player reads it from the next frame
                self.pending.lock().unwrap().seq = self.owned();
                if self.playing.is_none() {
                    self.request(self.playhead);
                }
            }
            Err(e) => {
                self.proxy_failed.push(file);
                self.note = Some(format!("A proxy for “{name}” couldn't be made: {e}").into());
            }
        }
        self.make_proxies(cx);
        cx.notify();
    }

    /// The project's proxies, for the inspector.
    pub(super) fn proxies_section(&self, body: Div, cx: &mut Context<Self>) -> Div {
        let Some(p) = &self.project else { return body };
        let wanting: Vec<&Media> = p.media.iter().filter(|m| m.wants_proxy()).collect();
        // (whether a proxy is there is a look at the disk: once per change, or per proxy made)
        let made = match self.proxies_made.get() {
            Some((rev, n)) if rev == self.revision => n,
            _ => {
                let n = wanting.iter().filter(|m| m.proxy().is_some()).count();
                self.proxies_made.set(Some((self.revision, n)));
                n
            }
        };
        let status = match (&self.proxying, p.proxies) {
            (_, false) => "Off: the player reads the original files.".to_string(),
            (Some((name, f)), _) => format!("Making a proxy for “{name}”… {:.0}%", f * 100.0),
            (None, _) if wanting.is_empty() => "On: videos larger than 1080p are edited through smaller copies (none here).".to_string(),
            (None, _) => format!("On: {made} of {} large videos edited through smaller copies. The export reads the originals.", wanting.len()),
        };
        body.child(label("PROXIES"))
            .child(self.chips("ed-proxies", &[("On", true), ("Off", false)], p.proxies, |this, v, cx| {
                this.change_project(|p| p.proxies = v, cx);
                this.make_proxies(cx);
            }, cx))
            // (its state, shown as it was: hint() is an ⓘ now)
            .child(line(status))
    }
}

/// A video's thumbnails, for its clips on the timeline.
pub(super) struct Strip {
    pub every_ms: u64,
    pub aspect: f32,
    pub images: Vec<Arc<RenderImage>>,
}

/// Thumbnail height in pixels (drawn at about half that, on a Retina screen).
const STRIP_H: u32 = 80;

/// A picture's one thumbnail, the same all along its clip.
fn picture_strip(file: &std::path::Path) -> Option<Strip> {
    let full = image::ImageReader::open(file).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let aspect = full.width().max(1) as f32 / full.height().max(1) as f32;
    let mut small = full.thumbnail_exact(((STRIP_H as f32 * aspect).round().max(2.0)) as u32, STRIP_H).to_rgba8();
    small.pixels_mut().for_each(|p| p.0.swap(0, 2));
    Some(Strip { every_ms: u64::MAX, aspect, images: vec![Arc::new(RenderImage::new([image::Frame::new(small)]))] })
}

impl EditSession {
    /// The Speed tab: one speed, a ramp, and a take's typing and quiet stretches made faster.
    pub(super) fn speed_section(&self, c: &lightair_render::sequence::Clip, mut body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let speed_title = super::looks::label("SPEED").when(c.speed_ramped(), |d| super::looks::with_hint(d, "Ramped: its keys set the speed. Choosing a speed here replaces the ramp."));
        body = body.child(speed_title).child(self.chips(
            "ed-speed",
            &[("0.25×", 25), ("0.5×", 50), ("1×", 100), ("1.5×", 150), ("2×", 200), ("4×", 400), ("8×", 800)],
            // (ramped: no one speed)
            if c.speed_ramped() { -1 } else { (c.speed * 100.0).round() as i32 },
            move |this, v, cx| {
                // one speed for the clip and its linked clips: a ramp they had goes
                let group = this.keyed_clips(cid, "speed");
                let mut ok = true;
                this.change(|s| ok = super::kit::one_speed(s, &group, v as f32 / 100.0), cx);
                if !ok {
                    this.note = Some("Slower would run into the next clip: make room first.".into());
                    cx.notify();
                }
            },
            cx,
        ));
        // a ramp: speed keyed over the clip (◇ at two moments, then shape the curve)
        if !c.is_scene() {
            body = body.child(super::looks::label("RAMP")).child(self.keyed(c, "speed", "Speed", std::rc::Rc::new(|v| format!("{v:.2}×")), 0.1, (0.1, 16.0), cx));
        }
        self.speedup_section(c, body, cx)
    }

    /// Filmstrips for the videos on video tracks, read on threads (once per file).
    pub(super) fn want_strips(&mut self) {
        let Some(seq) = self.view() else { return };
        use lightair_render::face_blur;
        let mut wanted: Vec<(Media, Option<lightair_render::sequence::ClipEffect>)> = Vec::new();
        // (a multicam's every angle: the Angles panel shows them)
        let angles: Vec<(Id, _)> = seq
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter_map(|c| Some((c.angle?, face_blur::on(&c.effects).cloned())))
            .filter_map(|(r, blur)| Some((seq.multicams.iter().find(|m| m.id == r.multicam)?, blur)))
            .flat_map(|(m, blur)| m.angles.iter().map(move |a| (a.media, blur.clone())))
            .collect();
        let tracks = seq.tracks.iter().filter(|t| t.kind == TrackKind::Video);
        let clips = tracks.flat_map(|t| t.clips.iter().map(move |c| (c.media, face_blur::on(&c.effects).or_else(|| face_blur::on(&t.effects)).cloned())));
        for (media, blur) in clips.chain(angles) {
            // (with Face blur on it: once its faces are found, and none where they can't be told
            // apart in time)
            let ready = |m: &Media| blur.is_none() || (m.guest().is_none() && face_blur::studied(m));
            if let Some(m) = seq.media(media).filter(|m| {
                // (a picture, a frozen frame among them, is one thumbnail; not with Face blur on it, whose faces aren't looked for here)
                (m.kind == MediaKind::Video || (m.kind == MediaKind::Image && blur.is_none()))
                    && !self.strips.contains_key(&(m.path.clone(), blur.is_some()))
                    && !wanted.iter().any(|(w, b)| w.path == m.path && b.is_some() == blur.is_some())
                    && ready(m)
            }) {
                wanted.push((m.clone(), blur));
            }
        }
        for (m, blur) in wanted {
            self.strips.insert((m.path.clone(), blur.is_some()), None);
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                if m.kind == MediaKind::Image {
                    let strip = picture_strip(&m.path).map(Arc::new);
                    let _ = tx.send(Done::Strip((m.path, false), strip));
                    return;
                }
                // about 400 along the whole video, at most two a second
                let every = (m.duration_ms / 400).max(500);
                let aspect = m.width.max(1) as f32 / m.height.max(1) as f32;
                // a proxy is quicker to read, when there is one
                let file = m.proxy().unwrap_or_else(|| m.path.clone());
                // a remote guest's own recording (a browser's: keyframes seconds apart, often an
                // hour long) from its keyframes alone, else it would take minutes; while it's
                // still coming, the part that's here
                let made = match m.guest() {
                    Some(g) => lightair_render::media::filmstrip_keyframes(&file, g.here_ms.unwrap_or(m.duration_ms), every, STRIP_H, aspect),
                    None => lightair_render::media::filmstrip(&file, m.duration_ms, every, STRIP_H, aspect),
                };
                let strip = made.ok().map(|(frames, size)| {
                    let images = frames
                        .into_iter()
                        .enumerate()
                        .map(|(i, f)| match &blur {
                            Some(b) => face_blur::still(b, &m, i as u64 * every, 300, &f, size).unwrap_or_else(|| vec![0; f.len()]),
                            None => f,
                        })
                        .filter_map(|f| image::RgbaImage::from_raw(size.0, size.1, f))
                        .map(|b| Arc::new(RenderImage::new([image::Frame::new(b)])))
                        .collect();
                    Arc::new(Strip { every_ms: every, aspect, images })
                });
                let _ = tx.send(Done::Strip((m.path, blur.is_some()), strip));
            });
        }
    }

    /// Thumbnails for the composition clips (a raw take's widgets among them): a few along each,
    /// drawn by what plays them, one at a time on one thread and never while the player plays or
    /// an export renders. Kept by what they show: the files and the values.
    pub(super) fn want_comp_strips(&mut self) {
        use std::hash::{Hash, Hasher};
        const ALONG: u64 = 40;
        let Some(seq) = self.view() else { return };
        let mut of = std::collections::HashMap::new();
        let mut wanted: Vec<(u64, Media, lightair_render::variables::Values)> = Vec::new();
        let project = lightair_render::variables::values_of(seq.variables, seq.values);
        for c in seq.tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| &t.clips) {
            let Some(m) = seq.media(c.media).filter(|m| m.kind == MediaKind::Composition && c.content.is_none()) else { continue };
            let values = lightair_render::variables::composition_values(m, c, &project);
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (&m.path, m.composition.as_ref().map(|i| &i.hash)).hash(&mut h);
            serde_json::to_string(&values).unwrap_or_default().hash(&mut h);
            let key = h.finish();
            of.insert(c.id, key);
            if !self.comp_strips.contains_key(&key) && !wanted.iter().any(|w| w.0 == key) {
                wanted.push((key, m.clone(), values));
            }
        }
        self.comp_strip_of = of;
        let Some(source) = super::compositions::source().filter(|_| !wanted.is_empty()) else { return };
        for w in &wanted {
            self.comp_strips.insert(w.0, None);
        }
        let (tx, busy) = (self.tx.clone(), self.strips_wait.clone());
        let _ = std::thread::Builder::new().name("composition-strips".into()).spawn(move || {
            for (key, m, values) in wanted {
                let every = (m.duration_ms / ALONG).max(500);
                let (w, h) = (m.width.max(1), m.height.max(1));
                let small = ((STRIP_H as f32 * w as f32 / h as f32).round().max(2.0) as u32, STRIP_H);
                let mut images = Vec::new();
                for t in (0..m.duration_ms.max(1)).step_by(every as usize) {
                    while busy.load(std::sync::atomic::Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                    // (as an export draws it: on a page of its own, apart from the player's)
                    let request = lightair_render::FrameRequest { media: &m, values: &values, time_s: t as f64 / 1000.0, size: (w, h), preview: false };
                    let Some(full) = source.frame(&request).and_then(|f| image::RgbaImage::from_raw(w, h, f.to_vec())) else { break };
                    let mut thumb = image::imageops::thumbnail(&full, small.0, small.1);
                    thumb.pixels_mut().for_each(|p| p.0.swap(0, 2));
                    images.push(Arc::new(RenderImage::new([image::Frame::new(thumb)])));
                }
                let strip = (!images.is_empty()).then(|| Arc::new(Strip { every_ms: every, aspect: w as f32 / h as f32, images }));
                if tx.send(Done::CompStrip(key, strip)).is_err() {
                    return;
                }
            }
        });
    }

    /// Thumbnails tiled along a video clip's visible part (`left`, `width`: its place in the
    /// lane; `height`: the clip's; `flat`: its colour).
    pub(super) fn filmstrip(&self, c: &lightair_render::sequence::Clip, m: Option<&Media>, left: f32, width: f32, height: f32, flat: Hsla) -> Option<AnyElement> {
        let blurred = lightair_render::face_blur::on(&c.effects).is_some()
            || self.seq().and_then(|s| s.find(c.id).map(|(t, _)| lightair_render::face_blur::on(&s.tracks[t].effects).is_some())).unwrap_or(false);
        let strip = match self.comp_strip_of.get(&c.id).or_else(|| self.scene_strip_of.get(&c.id)) {
            Some(key) => self.comp_strips.get(key)?.clone()?,
            None => self.strips.get(&(m?.path.clone(), blurred))?.clone()?,
        };
        let tw = (height * strip.aspect).max(8.0);
        let pps = self.pps();
        let first = ((-left).max(0.0) / tw).floor() * tw;
        let end = width.min(self.shown_w() - left);
        // (nothing of a privacy cut the person hasn't uncovered, in the clip's own time)
        let covers: Vec<(u64, u64)> = self.view().map(|v| lightair_render::covers::hidden(v, c)).unwrap_or_default();
        let x_of = |s: f32| (s - c.in_ms as f32) / c.speed.max(0.05) / 1000.0 * pps;
        let hidden = |i: usize| {
            let sample = i as u64 * strip.every_ms;
            covers.iter().any(|(a, b)| (*a..*b).contains(&sample))
        };
        let mut tiles = div().absolute().top_0().left_0().w(px(width)).h(px(height)).overflow_hidden();
        let last = strip.images.len().saturating_sub(1);
        let sample_at = |x: f32| (((c.in_ms as f32 + x / pps * 1000.0 * c.speed) / strip.every_ms as f32) as usize).min(last);
        let mut x = first;
        while x < end {
            // its picture, or the next along it that isn't hidden
            let picked = (sample_at(x)..=sample_at(x + tw * 0.9)).find(|i| !hidden(*i));
            if let Some(image) = picked.and_then(|i| strip.images.get(i)) {
                tiles = tiles.child(img(ImageSource::Render(image.clone())).absolute().left(px(x)).top_0().w(px(tw)).h(px(height)).object_fit(ObjectFit::Cover));
            }
            x += tw;
        }
        // where it's hidden: the clip's own colour
        for (a, b) in &covers {
            let (from, to) = (x_of(*a as f32).max(0.0), x_of(*b as f32).min(width));
            if to > from {
                tiles = tiles.child(div().absolute().top_0().left(px(from)).w(px(to - from)).h(px(height)).bg(flat));
            }
        }
        Some(tiles.into_any_element())
    }
}

impl EditSession {
    /// For the screenshot hooks: a large video (next to the workspace) added, so a proxy is
    /// made; or (`play`) the project played, silent, for four seconds, counting the frames shown.
    pub fn hook_speed(&mut self, play: bool, cx: &mut Context<Self>) {
        if play {
            self.change(|s| s.tracks.iter_mut().for_each(|t| t.muted = true), cx);
            self.seek(0, cx);
            self.shown = 0;
            self.shown_since = None;
            self.play(cx);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(4)).await;
                let _ = this.update(cx, |this, cx| {
                    let span = this.shown_since.map_or(0.0, |s| s.elapsed().as_secs_f64());
                    let fps = this.shown.saturating_sub(1) as f64 / span.max(0.001);
                    tracing::info!(frames = this.shown, after_first_s = format!("{span:.2}"), fps = format!("{fps:.1}"), size = ?this.preview_box, "editor playback");
                    this.stop(cx);
                });
            })
            .detach();
            return;
        }
        let big = self.workspace.as_ref().and_then(|w| w.parent()).map(|d| d.join("ed-media").join("Big.mp4")).and_then(|p| Media::from_file(&p).ok());
        if let Some(m) = big {
            self.change(
                |s| {
                    let id = s.add_media(m);
                    s.append(id);
                },
                cx,
            );
        }
        self.pick_only(None);
        self.make_proxies(cx);
    }
}
