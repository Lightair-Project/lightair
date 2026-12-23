# Lightair vs OBS benchmark

The same scenes, canvas, encoder, bitrate, keyframes, sound and preview size in Lightair and in a
vanilla OBS Studio, both driven through the same obs-websocket v5 requests (OBS's own server;
Lightair's compatible one). Results and findings: `lightair-docs/lightair/docs/benchmarks/`.

Needs: macOS, OBS 33 in /Applications, ffmpeg, Python with Pillow, a release bundle
(`cargo xtask bundle --release`), Lightair Travel and Stream Check built beside this repo.

```sh
python3 tools/bench/bench.py prepare        # OBS's copy and its own home, the media
python3 tools/bench/bench.py prove          # OBS once, briefly: your own settings aren't used or changed
python3 tools/bench/bench.py plan 3         # what three rounds do, and how long they take
python3 tools/bench/bench.py rounds 3       # the comparison, then the verdicts (target/bench/rounds/verdict.md)
python3 tools/bench/bench.py case obs live  # one case in one app, to try it
python3 tools/bench/bench.py whole before   # Lightair alone, everything it does (whole.py)
```

- **Your own OBS is never touched.** OBS runs from a copy with a home folder of its own
  (`CFFIXED_USER_HOME`, `target/bench/obs-home`). Each command that starts it takes the fingerprint of your
  settings folder (names, sizes, times, SHA-256) before and after, and stops if anything differs.
  Lightair runs with a home, a workspace and a port of its own, the Keychain off. Nothing starts while
  your own Lightair or OBS runs.
- **Mains power only.** Nothing is measured on battery, or under 20% charge: the same work costs another
  amount there. A run waits for it, and a case that loses power midway isn't counted.
- **`rounds` takes over the screen.** Both windows come to the front, and the game is full screen for
  some cases; leave the Mac alone meanwhile. The order of the two turns round each round.
- **A verdict per number:** better or worse only when every round of one app is past every round of
  the other by more than a person or a battery would notice (`LEAST`); else equal.
- Compare energy (`mw`, the kernel's estimate) and instructions (`ginstr`), not CPU %, which counts time
  on any core at any clock.
- OBS uses its default renderer (OpenGL on macOS; Metal is its experimental choice: `Renderer=Metal` in
  `obs_home`).
- **Not compared:** a real camera and microphone (films stand in for both), a real streaming service
  (Stream Check stands in), VMAF (Homebrew's ffmpeg has no libvmaf: SSIM and PSNR instead).
- Where the time goes: `wakes.py PID` (which threads wake, how often), `prof.py` on a `sample` file.

## Windows

`winbench.py` builds and measures the same scenario on Windows, against a portable copy of the
installed OBS (`OBS_DIR`, default `C:\Program Files\obs-studio`) whose settings live beside it, so
your own OBS settings are never touched. Plugins installed for all users
(`C:\ProgramData\obs-studio\plugins`) are moved aside while OBS runs and put back. Results:
[docs/benchmarks/lightair-vs-obs-windows.md](../../docs/benchmarks/lightair-vs-obs-windows.md).

Needs: Python with `psutil` and `pywin32`, ffmpeg, a release build with its runtime beside it
(`cargo build --release -p lightair-app -p lightair-web-helper`, then `cargo xtask dev --release`).

```
python tools/bench/winbench.py prepare          # portable OBS copy, its clean settings, media → target/bench-win
python tools/bench/winbench.py setup obs        # the six scenes in OBS (once)
python tools/bench/winbench.py setup lightair   # the same in a scratch Lightair workspace
python tools/bench/winbench.py run lightair r1  # 60 s idle on Gameplay, then 60 s recording, switching scenes
python tools/bench/winbench.py run obs r1
python tools/bench/winbench.py startup lightair 5
python tools/bench/winbench.py quick lightair t # 30 s idle (BENCH_SCENE picks another scene)
python tools/bench/threads.py PID 10            # where a running app's CPU goes, per thread
```

Alternate the apps between runs (a laptop warms up and clocks down), and compare CPU cycles
(`gcycles`, QueryProcessCycleTime) rather than CPU time: Windows counts CPU time in 15.6 ms
ticks and at whatever clock the core ran. GPU figures are Windows's own GPU Engine counters for
the app's processes. `BENCH_ENCODER` picks Lightair's recording encoder (x264 by default, as
the OBS profile).
