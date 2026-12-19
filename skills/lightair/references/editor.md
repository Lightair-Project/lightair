# Lightair's Editor over MCP

The Editor is Lightair's timeline editor for recordings and other media. It's separate from the
live scenes: its changes have their own undo (`editor_undo`), and it works on the **open
project** and its **shown canvas**. Almost every Editor tool takes `canvas?` to work on another
canvas than the one shown.

## The model

- A **project** has media (files and Library items) and one or more **canvases**.
- A **canvas** is one output frame (Landscape 1920×1080, Vertical 1080×1920, …), each with its own
  timeline. Copying a canvas to another size refits its pictures, which is how a vertical cut
  is made from a landscape one.
- A timeline has **tracks** (by index, from 0) holding **clips**. A clip plays part of a medium
  (`in_ms` to `out_ms` of the file) at a place on the timeline (`start_ms` to `end_ms`). A
  video's picture and sound are **linked** clips that move, trim and split together.
- Times are milliseconds. Clip positions (`x`, `y`) are pixels from the canvas centre. Editor
  colours are `"#RRGGBB"` strings (unlike the live scenes' numbers).
- Long jobs (transcribing, captions, multicam, tracking, export) run in the background. Start
  them, then check `editor_status` or `editor_export` status until they're done.

## Always start with

1. `editor_projects` list, then open or new.
2. `editor_timeline` for the shown canvas's tracks and clips. **Clip ids come from here.** Read
   it again after any edit that splits or moves clips: cuts make new clips.
3. `editor_status` catalog before using a filter, effect, transition, animation, blend mode,
   background or export preset by name. Use the names it gives.

After a change, look at it: `editor_snapshot` at the time you changed (and around it for
motion) shows the canvas as export would draw it.

## Tools

| Tool | Actions and arguments |
|---|---|
| `editor_projects` | list · new `name`, `size` ([w, h] or landscape, vertical, square, portrait), `fps?` (30) · open `project` · rename `name`, `project?` · save_copy |
| `delete_editor_project` | `project`. Deletes the file (media stay in the Library). Can't be undone; **asks** |
| `editor_canvases` | list · add `size?`, `name?`, `copy_of?` · select `canvas` · set `fps`, `background`, `safe_area`, `export_preset`, `name`, `proxies` · range `in_ms`, `out_ms` · clear_range |
| `delete_editor_canvas` | `canvas`. Never the last one; **asks** |
| `editor_timeline` | Reads the canvas: size, rate, length, playhead, markers, tracks and their clips |
| `editor_media` | list · add `item` (a Library item: a recording or take) or `file`, `at_ms?`, `track?`, `keep?` (only into media) · set `media`, `bin?`, `tags?`, `name?` |
| `editor_clip` | add `media`, `at_ms`, `track?` · move `clip`, `at_ms`, `track?` · trim `clip`, `start_ms?` / `end_ms?` · split `at_ms`, `clip?`, `alone?` · set `clip` + properties · key `clip`, `property`, `at_ms?`, `value?`, `ease?`, `curve?`, `remove?` · adjustment `at_ms?`, `duration_ms?` (5000) · delete `clips` |
| `editor_tracks` | `track` (index); `muted`, `solo`, `gain_db` (-60–12), `filter`, `effects_add` / `effects_remove`, `audio_effects_add` / `audio_effects_remove` |
| `editor_seek` | `at_ms` |
| `editor_status` | levels · tracking · export · multicams · catalog · sound `clip` · words `clip` · transcribing `clip?` · zooms (all read-only) |
| `editor_looks` | filter `clip`/`clips`, `preset`, brightness, contrast, saturation, temperature, vignette, blur · effect_add `clip`, `kind`, `settings?` · effect_set / effect_remove `effect` · transition `clip`, `kind`, `duration_ms?`, `every?` · animation `clip`, `slot` (in, out, combo), `kind`, `duration_ms?` |
| `editor_compose` | `clip`; set `blend`, `key` (none, chroma, luma) + key settings · mask_add `shape` (rectangle, ellipse, path + `points`), `x`, `y`, `w`, `h` (fractions), `feather`, `invert`, `mode` · mask_set / mask_remove `mask` |
| `editor_sound` | effect_add `clip`, `kind` · effect_set / effect_remove `effect` · voice `clip`, `amount` (0–1 or off), `podcast?`, `isolate?` · ducking `on`, `amount_db`, `threshold_db`, … , `reset?` · duck_as_keys `clip` |
| `editor_words` | transcribe `clip` · cut `clip`, `words` (numbers) or `ranges` ([start_ms, end_ms] in the file) · tighten `clip`, `fillers?`, `pauses?`, `pause_ms?` (900), `keep_ms?` (300) |
| `editor_zooms` | add `start_ms?`, `end_ms?`, `scale` (1–8), `follow?` or `x`, `y` (0–1) · set / remove `zoom` (number from 1) · show `on` |
| `editor_compound` | make `clips` · open / break `clip` · close |
| `editor_multicam` | make `clips` (2+, lined up by sound) · cut `angle`, `at_ms?` · sound `angle` |
| `editor_tracking` | start `clip`, `region` ([cx, cy, w, h] fractions), `at_ms?`, `direction?` · follow `mask` or `follower` |
| `editor_text` | `text`, `at_ms?`, `duration_ms?` (3000), `style?` (any of the Text panel's 68 styles by name: Title, Subtitle, Headline, Impact, Label, Breaking, Lower third, Lower third light, Meme, Comic, Neon, Neon pink, Classic, Marker, Pixel, Subscribe, Quote…; Title when none), `track?` |
| `editor_captions` | make (from the speech) · add `lines` ([[start_ms, end_ms, "words"], …]) |
| `editor_markers` | list · add `at_ms?` · remove `at_ms?` |
| `editor_export` | start `preset?`, `all?`, `loudness?` (off, streaming = -14 LUFS, podcast = -16, or a number), `subtitles?` (none, embed, srt, vtt, embed+srt), `folder?`, `batch?` ({rows or file, name pattern}: one file per row) · status · cancel · still `at_ms`, `format?` (png, jpeg), `path?` |
| `editor_snapshot` | `at_ms?` (the playhead), `clip?` (that clip alone), `width?` (960). A PNG of the canvas: **your eyes** after any edit |
| `editor_compositions` | list · new `block?`, `name?`, `at_ms?`, `track?`, `path?` (an existing folder) · lint `media` or `path` · check `media`, `frames?` (12) · reload `media` · set `clip`, `values` |
| `editor_blocks` | `kind?`, `query?`: Lightair's ready-made compositions |
| `editor_variables` | list · declare `name`, `kind`, `label?`, `default?`, `choices?` · set `values` · bind `clip`, `property`, `variable` (null unbinds) · delete `name` |
| `editor_templates` | list · save `name` · new `template`, `name?` |
| `editor_command` | list · run `command` (an Editor command id, such as split, marker, next-cut) |
| `editor_undo` | undo · redo |

`editor_clip` set properties: `volume` (0–4), `muted`, `duck`, `speed` (0.1–16), `x`, `y`,
`scale`, `rotation`, `opacity` (0–1), `tilt` ([x°, y°], ±89), `grade` ({lift, gamma, gain:
{r, g, b, master}, curves}, or null), `fade_in_ms`, `fade_out_ms`, `text` (a text clip),
`crop` ([left, top, right, bottom], 0–0.9), `flip_h`, `flip_v`, `radius` (0–0.5), `border`
({color, width} or null).

## Needs the person

- Transcribing (`editor_words` transcribe, `editor_captions` make) needs the speech model,
  downloaded once from the Editor's Captions panel. `editor_sound` voice with `isolate` needs the
  voice isolator model from Settings. If a call says the model is missing, tell the person where
  to get it.
- A project made by a newer Lightair opens read-only. `editor_projects` save_copy makes an
  editable copy.

## Workflows

**Cut a highlight from a recording** (the `cut_a_highlight` prompt):
1. `editor_projects` new, named after the moment, landscape.
2. `editor_media` add with `item` (the recording's Library title or id).
3. `editor_timeline`. Find the moment from the times given, or from the words
   (`editor_words` transcribe, wait for `editor_status` transcribing, then `editor_status`
   words).
4. `editor_clip` trim to that stretch (linked sound follows), then move it to 0.
5. `editor_text` a short title over the first seconds, style Title.
6. `editor_export` start with preset YouTube and loudness streaming, then status until done.
   Report the file's path and length.

**Clean up a talking-head recording:**
1. `editor_words` transcribe the clip; wait for it.
2. `editor_words` tighten (fillers and long pauses out).
3. `editor_sound` voice with `amount` 0.5 (stronger only if it's noisy).
4. `editor_captions` make, then export with `subtitles` embed+srt.

**Make the vertical version** (the `make_vertical` prompt):
1. `editor_canvases` list for the shown canvas.
2. `editor_canvases` add with `copy_of` that canvas and `size` vertical.
3. `editor_timeline` on the new canvas; fix titles or pictures that don't fit with
   `editor_clip` set (`x`, `y`, `scale`).
4. `editor_export` start with `all` and the vertical preset from `editor_status` catalog.

**Make a motion graphic** (a lower third, a title card, a chart): follow the loop in
[compositions.md](compositions.md): `editor_compositions` new (from a block when one fits),
write the files, lint, `editor_snapshot` at several times, fix, check.

**Duck music under a voice:** set `duck: true` on the music clip (`editor_clip` set), then tune
with `editor_sound` ducking (`amount_db` around 12–18).
