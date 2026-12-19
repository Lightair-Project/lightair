# Authoring compositions

A **composition** is a folder with an `index.html` that the Editor shows as one clip: motion
graphics, titles, lower thirds, charts, cards, anything a web page can draw. Lightair renders it
frame by frame in its own browser, so the same time always gives the same picture, in the
preview, in an export and in `lightair render`. The format is **HyperFrames-compatible**: a
HyperFrames composition opens as it is.

You write the files with your own file tools. Lightair reads them, reloads the clip when a file is
saved, lints them and shows you frames.

## The loop

1. **Start.** `editor_compositions` new, with `block` (an id from `editor_blocks`) to start from
   one of Lightair's blocks, or without it for an empty starter. Give `at_ms` and `track` to place
   it. It answers `media`, `clip` and `path`: the folder to write in. To use a folder that already
   exists, pass `path` instead.
2. **Write** `index.html` (and any CSS, JS, images, fonts) in that folder.
3. **Lint.** `editor_compositions` lint with `media`. Fix every error; read the warnings. Each
   problem names its line and element.
4. **Look.** `editor_snapshot` at several times over the clip: its first frame, the middle of
   each animation, the settled state, its last frame. Use `clip` to see it alone (transparent
   background), without it to see it over the footage. Times are ms on the canvas's timeline,
   so add the clip's `start_ms` (from `editor_timeline`).
5. **Fix** what looks wrong (text off the frame, overlap, a wrong colour, a jump), save, and look
   again. Saved files are picked up by themselves; `editor_compositions` reload forces it after
   you change the root's size or length.
6. **Check.** `editor_compositions` check with `media`. `identical: false` lists the times that
   differ: something there isn't driven by the timeline (see the time rules).
7. **Report** what you made and where it sits on the timeline.

## The format

```html
<!doctype html>
<html data-composition-variables='[
  {"id": "name", "type": "string", "label": "Name", "default": "Ada Lovelace"},
  {"id": "role", "type": "string", "label": "Role", "default": "Mathematician"},
  {"id": "accent", "type": "color", "label": "Accent", "default": "#FF5A36"}
]'>
<head>
<style>
  html, body { margin: 0; background: transparent; }
  #root { position: relative; width: 1920px; height: 1080px; overflow: hidden;
          font-family: "Inter"; }
  .bar { position: absolute; left: 120px; bottom: 160px; padding: 24px 40px;
         background: var(--accent); color: white;
         animation: in 600ms cubic-bezier(.2,.8,.2,1) 0.5s both; }
  @keyframes in { from { transform: translateX(-120%); } to { transform: none; } }
</style>
</head>
<body>
<div id="root" data-composition-id="main" data-start="0" data-duration="6"
     data-width="1920" data-height="1080" data-fps="30">
  <div id="bar" class="clip bar" data-start="0.5" data-duration="5" data-track-index="0">
    <div data-var-text="name" style="font-size: 64px; font-weight: 700"></div>
    <div data-var-text="role" style="font-size: 36px"></div>
  </div>
  <img id="logo" class="clip" src="logo.png" data-start="bar + 1" data-duration="3"
       data-track-index="1">
</div>
</body>
</html>
```

- **The root** carries `data-composition-id` (also its timeline's key), `data-start="0"`,
  `data-width`, `data-height` and `data-duration` (seconds). `data-fps` is Lightair's addition.
  Missing, they default to 1920×1080, 30 fps, and the end of the last timed element.
- **Timed elements** have an `id`, `data-start` and `data-duration` in seconds, and
  `class="clip"`. An element is shown only between its start and end. `data-track-index` is only
  the lane the Editor draws it in; paint order is CSS `z-index`.
- **Relative starts:** `data-start="intro"` (when `intro` ends), `"intro + 2"`, `"intro - 0.5"`.
  The element named must be in the same file and have a known length; cycles are errors.
- **Images** last 3 s unless given a duration. **`<video>` and `<audio>`** take `src`,
  `data-start`, `data-duration` (default: the file's length), `data-media-start` (trim),
  `data-playback-rate`, `data-volume` (1 is as recorded), `data-fade-in`, `data-fade-out`. A
  `<video>` needs `muted` or `data-has-audio="true"`. Never call `play()`, `pause()` or set
  `currentTime`: Lightair decodes video frames itself and mixes the sound with the timeline.
- **Nesting:** an element with `data-composition-src="parts/chart.html"`, its own
  `data-composition-id`, start, duration and size plays another composition inside this one
  (`data-variable-values` gives it values). Its variables are its own: the ones its file declares,
  filled from `data-variable-values`; it doesn't see the host's, and the host doesn't see its.
- **Assets** are files in the folder, by relative path. No network: remote URLs are lint errors.
- **Fonts:** every font bundled with Lightair works by its family name (`font-family: "Inter"`).
  Other fonts go in the folder with `@font-face`.
- **Background:** keep `html` and `body` transparent unless it's a full-frame card, so the
  composition keys over the footage.

## Time rules

The picture must be a pure function of time. Lightair seeks every frame, in any order, in fresh
pages, and the result must be the same.

- **Animate with something seekable:**
  - CSS animations and transitions, and WAAPI (`element.animate`) with **finite** durations and
    iteration counts. Lightair seeks them all through `document.getAnimations()` to the
    composition's time, so an animation on an element that starts at 0.5 s needs
    `animation-delay: 0.5s` (or `delay: 500` in WAAPI).
  - GSAP timelines, created **paused**, registered after their tweens are added:
    `window.__timelines = window.__timelines || {}; window.__timelines.main = tl;` (the key is
    the root's `data-composition-id`). The composition brings its own copy of GSAP; Lightair
    doesn't ship it.
  - Lottie players on the page.
- **Never** drive motion with `Date`, `performance.now()`, `requestAnimationFrame` loops,
  `setTimeout` or `setInterval`, or `Math.random()`. Lightair fakes time and seeds randomness,
  but the lint flags them and `check` catches what slips through. No infinite repeats.
- **Waiting for assets:** fonts, `<img>` and video frames are waited for. For anything else you
  load or compute asynchronously, hold the frame until it's ready:
  ```js
  const wait = lightair.hold("chart data");
  fetch("data.json").then((r) => r.json()).then((d) => { draw(d); lightair.release(wait); });
  ```
  A hold never released fails the frame after 30 s, naming it.
- The page is muted; sound comes only from `<audio>` and `<video data-has-audio>` elements.

## Variables

Declare them on `<html>` in `data-composition-variables`: a JSON array of `{id, type, label,
default}` (types `string`, `number`, `color`, `image`, `boolean`, `select` with `options`). Use
them with `data-var-text="id"` (an element's text), `data-var-src="id"` (an `<img>` or `<video>`
source) and CSS `var(--id)`.

- **One clip's values:** `editor_compositions` set with `clip` and `values` ({"name": "Grace
  Hopper"}). Ten clips of one lower third can carry ten names.
- **The project's variables** (`editor_variables`): declare one (kinds text, number, colour,
  media, toggle, choice), then bind a clip's `values.<id>` to it, or a text clip's `text`, a
  colour, a number, an effect setting or a clip's `media`. A text clip's words can also say
  `{{ name }}`. `editor_variables` set changes what's shown now.
- **Batch:** `editor_export` start with `batch`: `{"rows": [{"name": "Ada"}, {"name": "Grace"}],
  "name": "{{name}}.mp4"}`, or `{"file": "/path/rows.csv", "name": "{{name}}.mp4"}` (a CSV
  whose header row names the variables, or a JSON array of objects). One file per row; a row
  that fails says why in `editor_status` export and the rest go on.
- **Templates:** `editor_templates` save keeps the project as a template; new makes a project
  from one.

## Blocks

`editor_blocks` lists the blocks that come with Lightair (lower thirds, titles, callouts,
charts, countdowns, progress bars, social cards, subscribe buttons, transitions), filtered by
`kind` or `query`. Each is a composition with variables, written in CSS and WAAPI, fonts from
the bundled set. `editor_compositions` new with `block` copies it into the project: change its
values first, and its files only when the values can't do it. A block is a good model for a new
composition's structure.

## Stills and the render command

- `editor_export` still with `at_ms` writes one frame as a PNG or JPEG.
- `lightair render` renders without a window (Settings › Editor installs the command):

  ```sh
  lightair render <project.json | composition folder | index.html>
    [-o out.mp4] [--canvas NAME] [--preset NAME | --codec … --alpha]
    [--range 2s..8s] [--still 3.5s -o frame.png]
    [--variables values.json] [--batch rows.csv|rows.json --name "{{title}}.mp4"]
    [--workers N] [--check] [--json]
  ```

  `--check` renders frames twice in different orders and compares them, and names the element
  that probably moved (`moved` in the JSON: the topmost timed element where the first frame differs). `--json` prints
  progress as JSON lines. It exits non-zero on lint errors, a missing font or a hold that timed
  out, saying which.

## Phones

Lightair Editor on phones can't run a composition. The desktop bakes each composition clip into
a video with alpha after it stops changing and before the project goes to the phone;
`editor_compositions` list says whether each is `baked`. Nothing to do but let it finish.
