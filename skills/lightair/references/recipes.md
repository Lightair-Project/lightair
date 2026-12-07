# Recipes

Step lists for common jobs. Read the canvas size from `get_state` first; the numbers below assume
a 1920×1080 canvas, so scale them for any other. x and y are the top-left corner in canvas
pixels. Always finish with a `screenshot` of the scene and fix what looks wrong.

Unless the person says otherwise, build in a scene that isn't on air, and don't switch to it.

## Screen with a camera in the corner

1. `list_capture_targets` kind display (or window for one app's window). Ask the person which
   one if there are several and they didn't say.
2. `list_capture_targets` kind camera, the same way.
3. `create_scene` "Screen + Camera" (if a scene of that kind doesn't exist).
4. `add_object` kind display, `settings` {display: …}: fills the canvas by default.
5. `add_object` with the camera. If a camera source already exists in another scene, pass
   `source` with its id instead of making a new one. Place it bottom-right at 480×270 with a
   40 px margin: x 1400, y 770, width 480, height 270.
6. Optional: `studio_fx` set bg_remove on the camera object to drop its background.
7. `screenshot` with the scene's name.

## Just chatting (camera full screen)

1. Reuse the camera source (`source`), or `add_object` kind camera, filling the canvas.
2. `add_object` kind widget, `settings` {widget: "chat"}, on the right third: x 1340, y 60,
   width 540, height 960.
3. Optional: `studio_fx` set beauty or light on the camera.

## Lower third with a name

Either Lightair's widget, `add_object` kind widget, `settings` {widget: "lower-third"}, then
`get_source` to see its settings; or plain objects:
1. `add_object` kind color, `color` "#000000CC" (black at 80%), x 80, y 860, width 760,
   height 140, named "Lower third bar".
2. `add_object` kind text, `text` the name, `font` {size: 64, flags: 1}, x 110, y 870. White is
   the default; for another colour set `color1` and `color2` to the same "#RRGGBB".
3. `add_object` kind text, `text` the title or handle, `font` {size: 40, flags: 0}, x 110, y 940.

Show or hide them with `update_object` `visible`.

## Starting Soon (the `starting_soon` prompt)

1. `get_state`. Finish a scene named like "Starting Soon" if there is one; otherwise
   `create_scene` "Starting Soon". Don't put it on air.
2. A background: `add_object` kind color (fills the canvas), or an image the workspace already
   uses for branding.
3. `add_object` kind text with the title (default "Starting soon"), large, centred in the upper
   half.
4. `add_object` kind timer, `settings` {seconds: minutes × 60}, centred under the title.
5. If a music or media source exists, show it again (`source`) and set it to about -20 dB with
   `set_audio`. Otherwise skip music.
6. `screenshot` the scene, fix overlaps, and say what you made.

## Be Right Back

1. `create_scene` "BRB" (`panic` privacy looks for a scene named like BRB or Privacy).
2. A background (colour or image) and a text "Be right back".
3. Leave microphones out of it. When the person goes on a break, `panic` mute_all mutes every
   microphone and unmute_all brings them back.

## Before going live (the `preflight` prompt)

Change nothing; look and report.
1. `get_state`: what's on air; is anything already live or recording?
2. `outputs` list: each destination going live would include, its platform, canvas and whether
   it has what it needs.
3. `issues` list: anything wrong and the fixes on offer.
4. `get_stats`: frame rate against the canvas's, render time, lagged and skipped frames, CPU,
   memory, free disk.
5. `audio` levels: which tracks have sound, which are muted, anything clipping or silent that
   shouldn't be.
6. `stream_info` get: the title and category viewers will see on each platform.
7. `screenshot` of the program; say what's on it.
8. A short verdict: ready, or what to fix first. Don't go live unless the person asks.

## Ending the stream (the `wrap_up` prompt)

1. `get_state`: what's on air and what's running.
2. If a scene named like "Ending", "Outro" or "BRB" exists, `switch_scene` to it (asks while
   live).
3. Post a goodbye with `send_chat` only if the person gave one.
4. After about 20 seconds, `streaming` stop (asks), then `recording` stop if it's recording.
5. Say how long it ran and where the recording is (`recording` status).

## Something is wrong on air

1. `issues` list, and `get_stats` for dropped frames by cause.
2. A failed or reconnecting destination: `issues` fix with retry, or `outputs` retry.
3. Renderer lagging (`lagged_frames`): suggest hiding heavy sources (browsers, effects); don't
   remove anything without asking.
4. Encoder too slow (`output_skipped_frames`) or the network (`output_dropped_network`): tell
   the person; bitrate and encoder settings are theirs to change.
5. Something private on screen: `panic` privacy at once, then tell the person.
