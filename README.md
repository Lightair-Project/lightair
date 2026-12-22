<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="branding/final/lockup/lightair-lockup-white.svg">
    <img src="branding/final/lockup/lightair-lockup-ink.svg" alt="Lightair" height="64">
  </picture>
</p>

<p align="center">
  <b>Record it, zoom it, edit it, and go live.</b><br>
  App demos with zooms that follow your clicks, every screen, camera and mic in its own file, a real editor, and a live studio on Lightair's own engine.
</p>

<p align="center">
  <a href="https://github.com/Lightair-Project/lightair/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/Lightair-Project/lightair?label=release&color=FF3B4A"></a>
  <a href="https://github.com/Lightair-Project/lightair/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Lightair-Project/lightair/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: GPL-3.0-or-later" src="https://img.shields.io/badge/license-GPL--3.0--or--later-2A2A2D"></a>
  <a href="https://lightair.app"><img alt="Website: lightair.app" src="https://img.shields.io/badge/website-lightair.app-141414"></a>
</p>

<p align="center">
  <img src=".github/readme/editor-zoom.webp" alt="Lightair's Editor: a Studio take of an app on a gradient backdrop, a 2× zoom selected on the zoom track with its settings, the screen, backdrop, mic and music on their own tracks" width="100%">
</p>

Lightair is one app for app demos, podcasts and streams. Record a **Studio take** and it keeps the pointer, clicks and keys as data, so it can zoom where you clicked and redraw the pointer smooth; it keeps every screen, camera and mic in a file of its own; and its **Editor** cuts it all on a real timeline. The same app is a full live studio. Underneath is Lightair's own engine (a GPU compositor, a real-time mixer and the system's hardware encoders), with an interface written in **Rust** on **GPUI**.

## Download

| Platform | Get it | Needs |
|---|---|---|
| **macOS** | [Lightair-x.y.z.dmg](https://github.com/Lightair-Project/lightair/releases) (signed and notarized) | macOS 14 or later, Apple silicon |
| **Windows** | [Lightair-x.y.z-windows-x64-setup.exe](https://github.com/Lightair-Project/lightair/releases) (installer) | Windows 10 22H2 or 11, x64 |

Lightair updates itself (Settings › About), and never installs an update while you're live.

## What's inside

**Record app demos**
- **Studio takes**: a screen or window recorded raw, with the pointer, clicks and keys kept as data. Zoom in where you click, follow along while you type, redraw the pointer bigger and smoother, put the screen on a backdrop with rounded corners. Live in the scene, or afterwards in the Editor.
- **Every part, its own file**: each screen and camera at its own full size, and each mic and music track as its own WAV, beside the finished picture. The Library shows what's inside each take: trim or save any part.

**Edit in the same app**
- The **Editor**: video and audio tracks, a zoom track for takes (move, stretch and aim each zoom), titles and lower thirds that move, shapes, stickers, filters and transitions, captions from what's said, speed, markers, fades, voice cleaning and music that ducks under speech. Export to MP4.
- The **Library**: every recording, take, clip and export, by workspace and by day, searchable.

**Podcasts**
- Every mic a channel strip with **Voice Clarity** in one switch, every one recorded to its own file; face-aware camera effects; landscape and vertical at once.

<p align="center">
  <img src=".github/readme/editor-titles.webp" alt="The Editor's Text panel with title styles, a moving title selected with its settings, and a timeline of titles, a shape, a take, its backdrop and its sound" width="100%">
</p>

**Build the show**
- Layers and scenes you edit right on the canvas: move, resize, rotate, crop, with snapping, multi-select and undo for everything.
- One show, several **formats**: landscape, vertical, square or 4:5 canvases with their own layouts, auto-reframed, edited side by side, with platform safe areas.
- Transitions: Cut, Fade, **Move** (layers glide to their new places), Slide, Wipe, Dip and Stinger, plus Studio mode with Take.
- Cameras, screens, windows and apps, images, video, text, countdowns and clocks, and full Chromium browser layers.
- **Effects** on a camera, face-aware (the Lightair Effect Stack): skin, makeup, segmentation and looks, on Core ML (macOS). Colour correction, keying and the rest on any layer.
- Import your OBS scene collections.

**Sound right**
- A real mixer: channel strips with meters, faders, pan, trim, polarity, mono, cue and effects (Voice Clarity, EQ, compressor, limiter, VST3 plugins).
- Sends and mixes for headphones and a VOD track, per-app audio, multitrack recording, and EBU R128 loudness on the stream mix.

**Go live**
- Record to MP4, MKV or MOV with pause, chapter markers and split; clips from a replay buffer, with instant replay on air.
- Stream to many destinations at once over RTMP(S), SRT, RIST or WHIP; identical settings share one encoder. A Go Live review checks keys, encoder, upload, mic levels and disk first.
- Official sign-in for YouTube, Twitch, Kick and X: set the title and category from Lightair. Virtual camera.

**Your audience**
- One chat for Twitch, YouTube, Kick, TikTok, Bilibili, Douyu, Huya, Chzzk, SOOP, Niconico, TwitCasting and Showroom, with moderation.
- An Activity feed and tips through Streamlabs, StreamElements and Ko-fi, with nothing to host.
- Widgets served by Lightair itself: alert box, chat box, goal, event list, emote wall and combo, poll, prediction, wheel, leaderboard, subathon, credits, now playing, heart rate and more. StreamElements custom widgets import as they are.
- **Automations**: chat commands, timers and events that run chat replies, scene changes, sounds, speech, variables and lights (Philips Hue, Elgato Key Light, VTube Studio). Started from files, MIDI, game controllers or your voice. Streamer.bot actions import.

**Control it from anywhere**
- A remote API (JSON-RPC over WebSocket and HTTP), **obs-websocket v5 compatible** so OBS tools and decks work, and an MCP server so AI agents can run the show.
- A Stream Deck plugin, global shortcuts and a command palette (⌘K) for everything.

**An interface that gets out of the way**
- Every panel docks, tabs and rearranges: drop a tab at a sidebar's outer edge for a second sidebar, or open any panel in a window of its own.
- A console that tells you what needs attention (an unplugged mic, a stream that stopped) and fixes it.

<p align="center">
  <img src=".github/readme/formats.webp" alt="Landscape and vertical formats of one show side by side: the vertical one puts the camera on top and the chat below" width="100%">
</p>

## Build from source

You need Rust (stable), and on macOS Xcode, CMake and Ninja (the Effect Stack's face trackers).

```bash
git clone https://github.com/Lightair-Project/lightair.git && cd lightair
git submodule update --init --depth 1
cargo xtask modules   # the Lightair Effect Stack's face trackers
cargo xtask bundle    # target/debug/Lightair.app
open target/debug/Lightair.app
```

On Windows, `cargo xtask dev` and `cargo run` (the Windows app is still being moved onto Lightair's own engine). `cargo xtask tidy` frees `target/` space (incremental caches and stale hashed copies; `--dry-run` first). `cargo xtask` lists everything else: `test`, `precommit`, `dist` (the signed release build) and more. Releases are cut by tagging.

## Learn more

- [lightair.app](https://lightair.app): the website, with [Lightair for desktop](https://lightair.app/desktop) and the [changelog](https://lightair.app/changelog)
- [docs.lightair.app](https://docs.lightair.app): the documentation, with a guide to [coming from OBS](https://docs.lightair.app/desktop/get-started/coming-from-obs)
- [Brand](branding/README.md)

## License

GPL-3.0-or-later ([LICENSE](LICENSE)), or commercial terms from the copyright holder: Lightair is
dual-licensed ([LICENSING.md](LICENSING.md)). Contributions need the contributor licence agreement
([CONTRIBUTING.md](CONTRIBUTING.md)). The Lightair name, logo and icon are trademarks and aren't
licensed with the code ([LICENSING.md](LICENSING.md#trademarks-the-name-and-the-logo)). Lightair is
built on GPUI and gpui-kit (Apache-2.0).
