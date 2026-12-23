"""Lightair against OBS (docs/benchmarks/lightair-vs-obs.md): the same scenes, canvas, encoder,
bitrate, keyframes, sound and preview size in both, driven through the same obs-websocket v5
requests (OBS's own server; Lightair's compatible one), alternating, with a verdict per number.
Everything it makes goes in target/bench. macOS (Windows: winbench.py).

  bench.py prepare              OBS's copy, its own home and settings, the media, the scenes in both
  bench.py prove                starts OBS once, briefly: proves your own OBS settings aren't used or changed
  bench.py plan [N]             what a comparison of N rounds does and how long it takes
  bench.py rounds N [case,…]    the comparison (takes over the screen), then the verdicts
  bench.py verdict              the verdicts again, from what's in target/bench/rounds
  bench.py case APP CASE        one case, for trying it (APP: obs or lightair)
  bench.py whole TAG [part,…]   Lightair alone, everything it does (whole.py)

OBS runs from a copy, with a home folder of its own (CFFIXED_USER_HOME): your settings folder is
never moved, opened or written. Every command that starts OBS takes its fingerprint (names, sizes,
times, SHA-256) before and after, and stops if anything differs. Lightair runs a test copy with a
workspace and home of its own, the Keychain off.
"""
import base64, contextlib, hashlib, json, math, os, random, re, shutil, statistics, struct, subprocess, sys, time

TOOLS = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(TOOLS))
sys.path.insert(0, TOOLS)
import meter  # noqa: E402
from obsws import ObsWs, Rpc  # noqa: E402

B = os.environ.get("LIGHTAIR_BENCH_DIR", os.path.join(ROOT, "target", "bench"))
M = os.path.join(B, "media")
R = os.path.join(B, "rounds")
LIGHTAIR_APP = os.environ.get("LIGHTAIR_APP", os.path.join(ROOT, "target", "release", "Lightair.app"))
OBS_APP = os.path.join(B, "obs", "OBS.app")
OBS_HOME = os.path.join(B, "obs-home")
OBS_CFG = os.path.join(OBS_HOME, "Library", "Application Support", "obs-studio")
LA_HOME = os.path.join(B, "la-home")
LA_WS = os.path.join(B, "la.lightair")
TRAVEL = os.path.join(ROOT, "..", "Lightair Travel")
GAME = os.path.join(TRAVEL, "Builds", "macOS", "Lightair Travel.app", "Contents", "MacOS", "Lightair Travel")
GAME_ID = "app.lightair.travel"
CHECK = os.path.join(ROOT, "..", "stream-check", "target", "release", "stream-check")
OWNER = os.path.expanduser("~/Library/Application Support/obs-studio")
OWNER_PREFS = os.path.expanduser("~/Library/Preferences/com.obsproject.obs-studio.plist")
PORT = {"obs": 4460, "lightair": 4466}
PASSWORD = os.environ.get("BENCH_PASSWORD", "lightair-bench")
APPS = ("lightair", "obs")

# ------------------------------------------------------------------ what's equal in both

BITRATE, STREAM_KBPS, QUALITY_KBPS, AUDIO_KBPS, KEYINT = 12000, 6000, 6000, 192, 2
WINDOW = (1440, 900)  # points
# OBS's preview is set to a fixed scale, the picture in Lightair's canvas at that window size
# (1047 of 1920 pixels). A level is a step of about 1.067 (measured: -5 gives 1387 pixels): 1065 pixels
OBS_PREVIEW_LEVEL = -9
PREVIEW_FILE = os.path.join(B, "obs-preview.json")  # what same_preview found


def display_uuid():
    import ctypes
    cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
    cs = ctypes.CDLL("/System/Library/Frameworks/ColorSync.framework/ColorSync")
    cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
    cs.CGDisplayCreateUUIDFromDisplayID.restype = ctypes.c_void_p
    cf.CFUUIDCreateString.restype = ctypes.c_void_p
    cf.CFUUIDCreateString.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    cf.CFStringGetCString.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_long, ctypes.c_uint32]
    cs.CGDisplayCreateUUIDFromDisplayID.argtypes = [ctypes.c_uint32]
    s = cf.CFUUIDCreateString(None, cs.CGDisplayCreateUUIDFromDisplayID(cg.CGMainDisplayID()))
    buf = ctypes.create_string_buffer(64)
    cf.CFStringGetCString(s, buf, 64, 0x08000100)
    return buf.value.decode()


def film(name):
    return ("ffmpeg_source", {"local_file": os.path.join(M, name), "looping": True, "is_local_file": True})


def page(name, w, h):
    return ("browser_source", {"url": "file://" + os.path.join(M, name), "width": w, "height": h, "fps": 30, "fps_custom": True})


def picture(name):
    return ("image_source", {"file": os.path.join(M, name)})


def words(text, size):
    return ("text_ft2_source_v2", {"text": text, "font": {"face": "Helvetica Neue", "size": size, "flags": 1, "style": "Bold"}})


def game(app):
    """The game's picture: the app as the system captures it, wherever its window is."""
    if app == "obs":
        return ("screen_capture", {"type": 2, "application": GAME_ID, "display_uuid": display_uuid(), "show_cursor": False})
    return ("screen_capture", {"mode": 2, "app": GAME_ID, "cursor": False})


def inputs(app):
    return {
        "Background": picture("background.png"), "Overlay Tint": ("color_source_v3", {"color": 0x60000000, "width": 1920, "height": 1080}),
        "Gameplay Video": film("gameplay.mp4"), "Webcam": film("webcam.mp4"), "Cam Frame": picture("camframe.png"), "Logo": picture("logo.png"),
        "Alerts": page("alerts.html", 1920, 1080), "Chat": page("chat.html", 400, 800),
        "Title": words("LIVE: Benchmark Stream", 64), "Starting Text": words("Starting Soon", 120), "BRB Text": words("Be Right Back", 120),
        "Ending Text": words("Thanks for watching", 120), "Music": film("music.m4a"), "Mic": film("mic.m4a"),
        "Reference Film": film("reference.mov"), "Game Picture": game(app),
    }


FULL = (0, 0, 1920, 1080)
CAM = [("Webcam", (1400, 770, 480, 270)), ("Cam Frame", (1380, 750, 520, 310)), ("Logo", (40, 40, 120, 120)), ("Title", (40, 980)),
       ("Chat", (1480, 60, 400, 640)), ("Alerts", FULL), ("Mic", None), ("Music", None)]
# back to front: (input, (x, y, w, h) | (x, y) for text | None for sound)
LAYOUT = {
    "Starting Soon": [("Background", FULL), ("Overlay Tint", FULL), ("Logo", (760, 160, 400, 400)), ("Starting Text", (620, 640)), ("Alerts", FULL), ("Music", None)],
    "Gameplay": [("Gameplay Video", FULL)] + CAM,
    "Desktop": [("Game Picture", FULL)] + CAM,
    "Just Chatting": [("Background", FULL), ("Webcam", (80, 140, 1280, 720)), ("Chat", (1420, 140, 440, 800)), ("Title", (80, 900)), ("Alerts", FULL),
                      ("Mic", None), ("Music", None)],
    "BRB": [("Background", FULL), ("Gameplay Video", (1200, 80, 640, 360)), ("Overlay Tint", FULL), ("Logo", (760, 160, 400, 400)), ("BRB Text", (600, 640)), ("Music", None)],
    "Ending": [("Background", FULL), ("Logo", (760, 160, 400, 400)), ("Ending Text", (520, 640)), ("Music", None)],
    "Still": [("Background", FULL), ("Logo", (760, 160, 400, 400)), ("Title", (40, 980))],
    "Reference": [("Reference Film", FULL)],
    "Game": [("Game Picture", FULL)],
    "Load": [("Background", FULL)],
}
SCENES = list(LAYOUT)


# ------------------------------------------------------------------ your own OBS, untouched

def fingerprint():
    """Your OBS settings as they are: every file's size, times and contents."""
    out = {}
    for d, _, fs in os.walk(OWNER):
        st = os.stat(d)
        out[d] = [st.st_mtime_ns, st.st_ctime_ns]
        for f in fs:
            p = os.path.join(d, f)
            st = os.lstat(p)
            h = hashlib.sha256(open(p, "rb").read()).hexdigest() if os.path.isfile(p) else "link"
            out[p] = [st.st_size, st.st_mtime_ns, st.st_ctime_ns, h]
    if os.path.exists(OWNER_PREFS):
        st = os.stat(OWNER_PREFS)
        out[OWNER_PREFS] = [st.st_size, st.st_mtime_ns, hashlib.sha256(open(OWNER_PREFS, "rb").read()).hexdigest()]
    return out


def running():
    out = subprocess.run(["ps", "-A", "-o", "pid=,command="], capture_output=True, text=True).stdout
    return [(int(l.split(None, 1)[0]), l.split(None, 1)[1]) for l in out.splitlines() if len(l.split(None, 1)) == 2]


def yours():
    return [c for _, c in running() if c.startswith(("/Applications/Lightair.app/Contents/MacOS/lightair", "/Applications/OBS.app/Contents/MacOS/OBS"))]


@contextlib.contextmanager
def untouched():
    """Around anything that starts OBS: stops if your own settings differ afterwards."""
    if yours():
        sys.exit("your own Lightair or OBS is running: quit it first (nothing here touches it)")
    before = fingerprint()
    try:
        yield
    finally:
        after = fingerprint()
        changed = sorted(k for k in before.keys() | after.keys() if before.get(k) != after.get(k))
        json.dump({"when": time.strftime("%F %T"), "files": len(before), "changed": changed}, open(os.path.join(B, "obs-owner-check.json"), "w"), indent=1)
        if changed:
            sys.exit("STOPPED: your own OBS settings changed: " + ", ".join(changed[:5]))
        print(f"your own OBS settings: {len(before)} files and folders, none changed", flush=True)


# ------------------------------------------------------------------ the two apps

def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(text)


def obs_settings(size=(1920, 1080), fps=60, codec="h264", kbps=BITRATE):
    """OBS's profile for a case (it reads it as it starts)."""
    kind = {"h264": "com.apple.videotoolbox.videoencoder.ave.avc", "hevc": "com.apple.videotoolbox.videoencoder.ave.hevc"}[codec]
    rate = "FPSType=0\nFPSCommon=60" if fps == 60 else f"FPSType=1\nFPSInt={fps}"
    write(f"{OBS_CFG}/basic/profiles/Bench/basic.ini", f"""[General]
Name=Bench

[Video]
BaseCX={size[0]}
BaseCY={size[1]}
OutputCX={size[0]}
OutputCY={size[1]}
{rate}
ColorFormat=NV12
ColorSpace=709
ColorRange=Partial

[Audio]
SampleRate=48000
ChannelSetup=Stereo

[Output]
Mode=Advanced

[AdvOut]
Encoder=com.apple.videotoolbox.videoencoder.ave.avc
AudioEncoder=CoreAudio_AAC
TrackIndex=1
RecType=Standard
RecFilePath={os.path.join(B, "rec-obs")}
RecFormat2=mp4
RecEncoder={kind}
RecAudioEncoder=CoreAudio_AAC
RecTracks=1
Track1Bitrate={AUDIO_KBPS}
""")
    enc = lambda kbps, codec: json.dumps({"bitrate": kbps, "rate_control": "ABR", "profile": "high" if codec == "h264" else "main", "keyint_sec": KEYINT, "bframes": True})
    write(f"{OBS_CFG}/basic/profiles/Bench/recordEncoder.json", enc(kbps, codec))
    write(f"{OBS_CFG}/basic/profiles/Bench/streamEncoder.json", enc(STREAM_KBPS, "h264"))
    write(f"{OBS_CFG}/basic/profiles/Bench/service.json",
          json.dumps({"type": "rtmp_custom", "settings": {"server": "rtmp://localhost:1935/open", "key": "bench-obs", "use_auth": False}}))


def obs_preview(level=None):
    """OBS's preview at a fixed size (it keeps it in its scene collection, read as it starts)."""
    f = f"{OBS_CFG}/basic/scenes/Bench.json"
    if level is None:
        level = json.load(open(PREVIEW_FILE))["level"] if os.path.exists(PREVIEW_FILE) else OBS_PREVIEW_LEVEL
    d = json.load(open(f))
    d |= {"scaling_enabled": True, "scaling_level": level, "scaling_off_x": 0.0, "scaling_off_y": 0.0}
    write(f, json.dumps(d))
    return level


def same_preview():
    """The canvas as large in OBS's window as in Lightair's, within a zoom step: looked at, and OBS's zoom
    corrected, before anything is measured."""
    if os.path.exists(PREVIEW_FILE):
        return
    got = {}
    la = App("lightair").start()
    la.scene("Gameplay", 3)
    want = la.preview()
    la.quit()
    for level in (OBS_PREVIEW_LEVEL, None, None):
        level = got_next(got, want) if level is None else level
        json.dump({"level": level}, open(PREVIEW_FILE, "w"))
        ob = App("obs").start()
        ob.scene("Gameplay", 3)
        got[level] = ob.preview()
        ob.quit()
        print(f"preview: {want} pixels wide in Lightair, {got[level]} in OBS (zoom {level})", flush=True)
        if abs(got[level] / want - 1) < 0.05:
            json.dump({"level": level, "obs": got[level], "lightair": want}, open(PREVIEW_FILE, "w"))
            return
    os.remove(PREVIEW_FILE)
    raise SystemExit("OBS's preview can't be made the size of Lightair's: the comparison would be unfair")


def got_next(got, want):
    """The zoom to try next, from the sizes seen (a level is the same factor each time; 0 is full size)."""
    level, px = list(got.items())[-1]
    factor = (px / 1920) ** (1 / level) if level else 1.067
    return round(math.log(want / 1920) / math.log(factor))


def geometry(w, h):
    """A window's place as Qt saves it (QWidget::saveGeometry, version 3): top left, this size."""
    x, y = 36, 40
    rect = struct.pack(">iiii", x, y, x + w - 1, y + h - 1)
    return base64.b64encode(struct.pack(">IHH", 0x1D9D0CB, 3, 0) + rect + rect + struct.pack(">iBB", 0, 0, 0) + struct.pack(">i", 1512) + rect).decode()


def obs_home():
    """OBS's own home: a clean profile, an empty scene collection, its web server on, no plugins
    of anyone's."""
    here = os.path.dirname(OBS_CFG)
    write(f"{OBS_CFG}/global.ini", f"""[General]
Pre31Migrated=true
Pre33.0Migrated=true
MaxLogs=10
EnableAutoUpdates=false
MacOSPermissionsDialogLastShown=1
LastVersion=553648128

[Video]
Renderer=OpenGL

[Locations]
Configuration={here}
SceneCollections={here}
Profiles={here}
PluginManagerSettings={here}
""")
    write(f"{OBS_CFG}/user.ini", f"""[General]
FirstRun=true
ConfirmOnExit=false

[Basic]
Profile=Bench
ProfileDir=Bench
SceneCollection=Bench
SceneCollectionFile=Bench

[BasicWindow]
geometry={geometry(*WINDOW)}
PreviewEnabled=true
WarnBeforeStoppingRecord=false
WarnBeforeStartingStream=false
WarnBeforeStoppingStream=false
""")
    write(f"{OBS_CFG}/plugin_config/obs-websocket/config.json", json.dumps({"alerts_enabled": False, "auth_required": False, "first_load": False,
          "server_enabled": True, "server_password": "", "server_port": PORT["obs"]}))
    if not os.path.exists(f"{OBS_CFG}/basic/scenes/Bench.json"):
        write(f"{OBS_CFG}/basic/scenes/Bench.json", json.dumps({"name": "Bench", "current_scene": "Scene", "current_program_scene": "Scene",
              "scene_order": [{"name": "Scene"}], "sources": [{"id": "scene", "versioned_id": "scene", "name": "Scene", "uuid": "2f7c1b7e-0d3a-4b8e-9a51-1c2d3e4f5a6b",
              "settings": {"items": [], "id_counter": 0}}], "transitions": [], "current_transition": "Fade", "transition_duration": 300,
              "scaling_enabled": True, "scaling_level": OBS_PREVIEW_LEVEL, "scaling_off_x": 0.0, "scaling_off_y": 0.0}))
    obs_settings()


class App:
    """One of the two, running (or not yet)."""

    def __init__(self, name):
        self.name, self.pid, self.o, self.rpc = name, None, None, None
        self.rec = os.path.join(B, "rec-obs" if name == "obs" else "rec-la")
        self.file = os.path.join(B, "la-check.txt")
        self.out = os.path.join(B, f"{name}-stdout.log")
        os.makedirs(self.rec, exist_ok=True)

    def launch(self, driver=True):
        assert self.find() is None, f"{self.name} already running"
        cmd = ["open", "-n"]
        if self.name == "obs":
            env = {"CFFIXED_USER_HOME": OBS_HOME, "HOME": OBS_HOME}
            args = ["--disable-updater", "--disable-shutdown-check", "--disable-missing-files-check"]
        else:
            open(self.file, "w").close()
            env = {"HOME": LA_HOME, "LIGHTAIR_PROJECT": LA_WS, "LIGHTAIR_REMOTE_PORT": str(PORT["lightair"]), "LIGHTAIR_LOG": "info", "LIGHTAIR_STARTER": "plain",
                   "LIGHTAIR_NO_KEYCHAIN": "1", "LIGHTAIR_REMOTE_PASSWORD": PASSWORD, "LIGHTAIR_PIAIR": "0", "LIGHTAIR_WINDOW": f"{WINDOW[0]}x{WINDOW[1]}"}
            if driver:
                env |= {"LIGHTAIR_OPEN": "check-driver", "LIGHTAIR_CHECK_FILE": self.file}
            args = ["-ApplePersistenceIgnoreState", "YES"]
        for k, v in env.items():
            cmd += ["--env", f"{k}={v}"]
        t0 = time.time()
        subprocess.run(cmd + ["--stdout", self.out, "--stderr", self.out, OBS_APP if self.name == "obs" else LIGHTAIR_APP, "--args"] + args, check=True)
        return t0

    def find(self):
        exe = OBS_APP + "/Contents/MacOS/OBS" if self.name == "obs" else LIGHTAIR_APP + "/Contents/MacOS/lightair"
        found = [p for p, c in running() if c.startswith(exe) and "--crash-watch" not in c]
        self.pid = min(found) if found else None
        return self.pid

    def window(self):
        r = subprocess.run([os.path.join(B, "winup"), str(self.pid)], capture_output=True, text=True).stdout.strip()
        return r or None

    def connect(self, wait=60):
        until, last = time.time() + wait, None
        while time.time() < until:
            try:
                self.o = ObsWs(port=PORT[self.name], password=None if self.name == "obs" else PASSWORD, timeout=30)
                return self.o
            except Exception as e:  # not up yet
                last = e
                time.sleep(0.03)
        raise RuntimeError(f"{self.name}: no websocket ({last})")

    def ready(self, wait=60):
        """The scenes are loaded and one is on air."""
        self.connect(wait)
        until = time.time() + wait
        while time.time() < until:
            with contextlib.suppress(Exception):
                r = self.o.req("GetSceneList")
                if set(SCENES) <= {s["sceneName"] for s in r["scenes"]} and r["currentProgramSceneName"] in SCENES:
                    self.find()
                    return
            time.sleep(0.02)
        raise RuntimeError(f"{self.name}: its scenes never loaded (bench.py prepare)")

    def start(self, **settings):
        """Up, with a case's settings, its window in front."""
        self.settings = settings
        if self.name == "obs":
            obs_settings(**settings)
            obs_preview()
            self.launch()
            self.ready()
        else:
            self.launch()
            self.ready()
            self.lightair_settings(**settings)
            self.do("raise")
        time.sleep(1)
        return self

    def lightair_settings(self, size=(1920, 1080), fps=60, codec="h264", kbps=BITRATE):
        r = self.rpc = Rpc(port=PORT["lightair"], password=PASSWORD)
        ws = r.call("workspace.get")
        canvas, rec = ws["canvases"][0], ws["outputs"]["recording"]
        cmds = []
        if (canvas["width"], canvas["height"], canvas["fps_num"]) != (*size, fps):
            cmds.append({"UpdateCanvas": {"canvas": dict(canvas, width=size[0], height=size[1], fps_num=fps, fps_den=1)}})
        cmds.append({"SetRecordingSettings": {"settings": dict(rec, folder=self.rec, container="mp4", bitrate_kbps=kbps, encoder=codec, audio_kbps=AUDIO_KBPS, raw=False)}})
        cmds.append({"SetStreamBitrate": {"kbps": STREAM_KBPS}})
        r.call("commands.execute", {"commands": cmds})

    def do(self, line):
        """A check driver's command (Lightair only)."""
        with open(self.file, "a") as f:
            f.write(line + "\n")
        time.sleep(0.6)

    def scene(self, name, settle=8):
        self.o.req("SetCurrentProgramScene", {"sceneName": name})
        self.drawn()
        time.sleep(settle)

    def drawn(self, wait=20):
        """The pages of the scene on air really show in the app: measuring one that doesn't draw them would
        flatter it. Looked for in the scene's own picture, the same way in both."""
        until, blank = time.time() + wait, ["?"]
        while blank and time.time() < until:
            scene = self.o.req("GetCurrentProgramScene")["currentProgramSceneName"]
            pages = [(n, box) for n, box in LAYOUT[scene] if n in ("Alerts", "Chat")]
            if not pages:
                return
            blank = self.blank(scene, pages)
            if blank:
                time.sleep(1)
        if blank:
            raise RuntimeError(f"{self.name}: not drawn, so nothing is measured: {', '.join(blank)}")

    def blank(self, scene, pages):
        import io
        from PIL import Image
        r = self.o.req("GetSourceScreenshot", {"sourceName": scene, "imageFormat": "png", "imageWidth": 1920, "imageHeight": 1080}, check=False)
        if "imageData" not in r:
            return ["the scene's picture"]
        im = Image.open(io.BytesIO(base64.b64decode(r["imageData"].split(",", 1)[1]))).convert("RGB")
        out = []
        for name, (x, y, w, h) in pages:
            # (their white words; the alert's card is 600 by 140 in the middle of its page)
            part = im.crop((660, 80, 1260, 240) if name == "Alerts" else (x, y, x + w, y + h))
            white = sum(n for n, c in part.getcolors(1 << 24) if min(c) > 225)
            if white < 150:
                out.append(name)
        return out

    def preview(self):
        """How wide the canvas is drawn in the window, in pixels (the film's bars, on both apps' dark
        ground)."""
        from PIL import Image
        f, w = os.path.join(B, f"{self.name}-window.png"), self.window()
        if not w:
            return None
        subprocess.run(["screencapture", "-x", "-o", f"-l{w}", f])
        im = Image.open(f).convert("RGB")
        best = 0
        for y in range(im.height // 6, im.height // 2, 12):
            run = 0
            for x in range(im.width):
                run = run + 1 if max(im.getpixel((x, y))) > 90 else 0
                best = max(best, run)
        return best

    def measure(self, secs, during=None):
        s0 = self.o.req("GetStats")
        out = meter.measure(self.pid, secs, during)
        s1 = self.o.req("GetStats")
        out["render_ms"] = s1["averageFrameRenderTime"]
        out["fps"] = (s1["renderTotalFrames"] - s0["renderTotalFrames"]) / secs
        out["lost"] = (s1["renderSkippedFrames"] - s0["renderSkippedFrames"]) + (s1["outputSkippedFrames"] - s0["outputSkippedFrames"])
        return out

    def record(self, secs, during=None):
        """A recording: what it cost, how long it took to start and stop, its file."""
        t = time.time()
        self.o.req("StartRecord")
        while not self.o.req("GetRecordStatus")["outputActive"] and time.time() - t < 10:
            time.sleep(0.02)
        started = time.time() - t
        time.sleep(3)
        out = self.measure(secs, during)
        t = time.time()
        path = self.o.req("StopRecord").get("outputPath")
        while self.o.req("GetRecordStatus")["outputActive"] and time.time() - t < 20:
            time.sleep(0.02)
        out["start_s"], out["stop_s"] = started, time.time() - t
        time.sleep(3)
        if not path or not os.path.exists(path):
            files = [os.path.join(self.rec, f) for f in os.listdir(self.rec) if f.endswith((".mp4", ".mov"))]
            path = max(files, key=os.path.getmtime) if files else None
        out["file"] = path
        return out

    def stream(self, on):
        if on and self.name == "lightair" and not getattr(self, "destination", False):
            self.do("soak-dest rtmp://localhost:1935/open bench-lightair")
            self.destination = True
        self.o.req("StartStream" if on else "StopStream")
        time.sleep(6 if on else 2)

    def quit(self):
        t = time.time()
        for c in (self.o, self.rpc):
            with contextlib.suppress(Exception):
                c.s.close()
        self.o = self.rpc = None
        self.destination = False
        if not self.pid:
            return None
        subprocess.run([os.path.join(B, "appquit"), str(self.pid)], capture_output=True)
        while time.time() - t < 30 and any(p == self.pid for p, _ in running()):
            time.sleep(0.02)
        took = time.time() - t
        if any(p == self.pid for p, _ in running()):
            os.kill(self.pid, 9)
            took = None
        self.pid = None
        return took


# ------------------------------------------------------------------ the scenes, in both

def build(app):
    """The scenes made in a running app, through the same requests."""
    o = app.o
    made, kinds = set(), inputs(app.name)
    have = {s["sceneName"] for s in o.req("GetSceneList")["scenes"]}
    for scene in SCENES:
        if scene not in have:
            o.req("CreateScene", {"sceneName": scene})
    for scene in SCENES:
        for name, box in LAYOUT[scene]:
            if name not in made:
                kind, settings = kinds[name]
                item = o.req("CreateInput", {"sceneName": scene, "inputName": name, "inputKind": kind, "inputSettings": settings})["sceneItemId"]
                made.add(name)
            else:
                item = o.req("CreateSceneItem", {"sceneName": scene, "sourceName": name})["sceneItemId"]
            place(o, scene, item, box)
    o.req("SetInputVolume", {"inputName": "Music", "inputVolumeDb": -20})
    o.req("SetCurrentProgramScene", {"sceneName": "Still"})
    for s in o.req("GetSceneList")["scenes"]:
        if s["sceneName"] not in SCENES:
            o.req("RemoveScene", {"sceneName": s["sceneName"]})


def place(o, scene, item, box):
    if box is None:
        return
    t = {"positionX": box[0], "positionY": box[1], "alignment": 5}
    if len(box) == 4:
        t |= {"boundsType": "OBS_BOUNDS_STRETCH", "boundsWidth": box[2], "boundsHeight": box[3], "boundsAlignment": 0}
    o.req("SetSceneItemTransform", {"sceneName": scene, "sceneItemId": item, "sceneItemTransform": t})


# ------------------------------------------------------------------ the game

@contextlib.contextmanager
def playing(seconds, *extra, size=None, fullscreen=True):
    """Lightair Travel, full screen, with its barcode; its own frame log says whether it kept up."""
    log = os.path.join(R, "game")
    os.makedirs(log, exist_ok=True)
    w, h = size or (1920, 1080)
    p = subprocess.Popen([GAME, "-screen-width", str(w), "-screen-height", str(h), "-screen-fullscreen", "1" if fullscreen else "0", "-logFile", log + "/player.log",
                          "--seed", "1", "--fps", "60", "--quality", "medium", "--duration", str(seconds), "--overlay",
                          "--frames-log", log + "/frames.csv", "--summary", log + "/summary.json", *extra], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    time.sleep(6)
    try:
        yield p
    finally:
        if p.poll() is None:
            p.terminate()
            with contextlib.suppress(Exception):
                p.wait(10)


def capture_again(app):
    """The game's capture made anew, now that the game runs (an app not running can't be captured)."""
    app.o.req("SetInputSettings", {"inputName": "Game Picture", "inputSettings": game(app.name)[1]})


def barcode(path):
    sys.path.insert(0, os.path.join(TRAVEL, "Tools"))
    import analyze_recording as rec
    r = rec.analyze(path)
    if "error" in r:
        return {"error": r["error"]}
    minutes = max(1e-6, (r["frames"][-1]["pts"] - r["frames"][0]["pts"]) / 60)
    out = {"lost_per_min": sum(d["missing"] for d in r["dropped"]) / minutes, "repeated_per_min": len(r["repeated"]) / minutes, "out_of_order": len(r["out_of_order"])}
    if "sync" in r:
        out |= {"sound_after_picture_ms": r["sync"]["mean_ms"], "sync_spread_ms": r["sync"]["spread_ms"], "sync_drift_ms_per_min": r["sync"]["drift_ms_per_min"]}
    return out, r["frames"]


def ffprobe(path):
    import whole
    return whole.probe(path) if path else {}


# ------------------------------------------------------------------ the cases

def case_startup(app):
    """Launch to window, to ready (scenes loaded, answering), and quitting; four in a row, the first
    one (which warms the disk up) left out."""
    runs = []
    for i in range(4):
        t0 = app.launch(driver=False)
        window = None
        while time.time() - t0 < 60 and window is None:
            if (app.pid or app.find()) and app.window():
                window = time.time() - t0
            time.sleep(0.01)
        app.ready()
        ready = time.time() - t0
        time.sleep(3)
        mb = sum(u[7] for u in meter.Snapshot(app.pid).use.values()) / 1e6
        q = app.quit()
        if i:
            runs.append({"window_s": window, "ready_s": ready, "mb_after_3s": mb, "quit_s": q})
        time.sleep(11)
    return {"startup": {k: statistics.median([r[k] for r in runs if r[k] is not None] or [float("nan")]) for k in runs[0]}}


def cost(v):
    return {k: v[k] for k in ("mw", "ginstr", "gpu_ms", "server_gpu_ms", "server_cpu", "media_cpu", "mb", "wakes", "render_ms", "lost", "disk_kb", "threads") if k in v}


def case_live(app, secs=40):
    """At rest (nothing moves), Gameplay, then recording while the scenes switch, streaming, and both."""
    out = {}
    app.start()
    app.scene("Still", 12)
    out["rest"] = cost(app.measure(secs))
    app.scene("Gameplay", 10)
    out["gameplay"] = cost(app.measure(secs))
    order = ["Just Chatting", "BRB", "Gameplay", "Starting Soon"]
    r = app.record(secs, lambda k: k % 10 == 9 and app.o.req("SetCurrentProgramScene", {"sceneName": order[(k // 10) % 4]}))
    out["record_h264"] = cost(r) | {k: r[k] for k in ("start_s", "stop_s")} | {f"file_{k}": v for k, v in ffprobe(r["file"]).items() if k in ("lost", "mbps")}
    app.scene("Gameplay", 4)
    app.stream(True)
    out["stream"] = cost(app.measure(secs))
    r = app.record(secs)
    out["stream_and_record"] = cost(r) | {f"file_{k}": v for k, v in ffprobe(r["file"]).items() if k in ("lost", "mbps")}
    app.stream(False)
    app.quit()
    return out


def case_hevc(app, secs=40):
    """Recording in HEVC."""
    app.start(codec="hevc")
    app.scene("Gameplay", 10)
    r = app.record(secs)
    app.quit()
    return {"record_hevc": cost(r) | {f"file_{k}": v for k, v in ffprobe(r["file"]).items() if k in ("lost", "mbps")}}


def case_desktop(app, secs=40):
    """The game full screen, captured, with the camera and pages over it; then recorded."""
    out = {}
    app.start()
    with playing(200):
        capture_again(app)
        app.scene("Desktop", 8)
        out["desktop"] = cost(app.measure(secs))
        app.scene("Game", 4)
        r = app.record(secs)
    app.quit()
    out["desktop_recorded"] = cost(r)
    b = barcode(r["file"]) if r["file"] else {"error": "no file"}
    out["desktop_recorded"] |= b[0] if isinstance(b, tuple) else b
    return out


def case_big(app, secs=40):
    """4K at 60, recorded in HEVC at 40 Mbps."""
    app.start(size=(3840, 2160), codec="hevc", kbps=40000)
    app.scene("Gameplay", 10)
    r = app.record(secs)
    app.quit()
    return {"4k60": cost(r) | {f"file_{k}": v for k, v in ffprobe(r["file"]).items() if k in ("lost", "mbps")}}


def case_fast(app, secs=40):
    """1080p at 120, recorded."""
    app.start(fps=120, kbps=20000)
    app.scene("Gameplay", 10)
    r = app.record(secs)
    app.quit()
    return {"1080p120": cost(r) | {f"file_{k}": v for k, v in ffprobe(r["file"]).items() if k in ("lost", "mbps", "fps")}}


def case_load(app, steps=12, secs=10):
    """More and more moving sources (two films and a page a step) until pictures are lost."""
    app.start()
    app.scene("Load", 5)
    held, last = 0, {}
    for i in range(steps):
        x, y = (i % 4) * 480, (i // 4) * 270
        for name, kind, box in ((f"F{i}", film("gameplay.mp4"), (x, y, 480, 270)), (f"C{i}", film("webcam.mp4"), (x + 240, y + 135, 240, 135)),
                                (f"P{i}", page("alerts.html", 1920, 1080), (x, y, 480, 270))):
            item = app.o.req("CreateInput", {"sceneName": "Load", "inputName": name, "inputKind": kind[0], "inputSettings": kind[1]})["sceneItemId"]
            place(app.o, "Load", item, box)
        time.sleep(4)
        v = app.measure(secs)
        print("   ", app.name, "sources", 3 * (i + 1), "lost", v["lost"], "fps", round(v["fps"], 1), "mW", round(v["mw"]), flush=True)
        if v["lost"] > 60 * secs * 0.01 or v["fps"] < 59.0:
            break
        held, last = 3 * (i + 1), v
    for i in range(steps):
        for n in "FCP":
            with contextlib.suppress(Exception):
                app.o.req("RemoveInput", {"inputName": f"{n}{i}"})
    app.quit()
    return {"load": {"sources_held": held, "most_tried": 3 * steps, "mw_at_most": last.get("mw"), "mb_at_most": last.get("mb")}}


def case_quality(app, secs=30):
    """The same frames (the game's, made one by one: media/reference.mov) recorded at 6 Mbps in H.264
    and HEVC; each recorded picture against the very frame it shows (its barcode says which)."""
    out = {}
    for codec in ("h264", "hevc"):
        app.start(codec=codec, kbps=QUALITY_KBPS)
        app.scene("Reference", 6)
        r = app.record(secs)
        app.quit()
        b = barcode(r["file"]) if r["file"] else None
        if not isinstance(b, tuple):
            out[f"quality_{codec}"] = {"error": str(b)}
            continue
        out[f"quality_{codec}"] = compared(r["file"], b[1]) | {"mbps": ffprobe(r["file"]).get("mbps")}
        time.sleep(3)
    return out


def compared(path, frames):
    """SSIM and PSNR (dB) over the longest run of recorded pictures that follow each other."""
    ref = [f["frame"] for f in json.load(open(os.path.join(M, "reference.json")))]
    at = {n: i for i, n in enumerate(ref)}
    best, start = (0, 0), 0
    for i in range(1, len(frames) + 1):
        if i == len(frames) or frames[i]["frame"] != frames[i - 1]["frame"] + 1:
            best = max(best, (i - start, start))
            start = i
    n, a = best
    b = at.get(frames[a]["frame"]) if n else None
    if b is None or n < 60:
        return {"error": f"only {n} pictures in a row"}
    n = min(n, len(ref) - b)
    same = "format=yuv420p,scale=in_range=tv:out_range=tv"
    g = (f"[0:v]trim=start_frame={a}:end_frame={a + n},setpts=N/60/TB,{same},split[x][x2];[1:v]trim=start_frame={b}:end_frame={b + n},setpts=N/60/TB,{same},split[y][y2];"
         "[x][y]ssim;[x2][y2]psnr")
    r = subprocess.run(["ffmpeg", "-hide_banner", "-i", path, "-i", os.path.join(M, "reference.mov"), "-filter_complex", g, "-f", "null", "-"], capture_output=True, text=True).stderr
    s, p = re.search(r"SSIM .*All:[\d.]+ \(([\d.]+|inf)\)", r), re.search(r"PSNR .*average:([\d.]+)", r)
    return {"ssim_db": float(s[1]) if s else None, "psnr_db": float(p[1]) if p else None, "pictures": n}


def case_sync(app, secs=60):
    """The game's test pattern with its flashes and beeps, captured with its sound, recorded: sound
    against picture, and pictures lost or repeated. (The beeps are heard.)"""
    app.start()
    if app.name == "lightair":
        ids = app.rpc.call("audio.add", {"kind": "app", "app": GAME_ID, "name": "Game sound"})
    with playing(secs + 60, "--scene", "sync"):
        if app.name == "obs":
            app.o.req("CreateInput", {"sceneName": "Game", "inputName": "Game sound", "inputKind": "sck_audio_capture", "inputSettings": {"type": 1, "application": GAME_ID}})
        capture_again(app)
        app.scene("Game", 6)
        r = app.record(secs)
    with contextlib.suppress(Exception):
        if app.name == "obs":
            app.o.req("RemoveInput", {"inputName": "Game sound"})
        else:
            app.rpc.call("source.remove", {"source": ids["source"]})
    app.quit()
    b = barcode(r["file"]) if r["file"] else {"error": "no file"}
    return {"sync": b[0] if isinstance(b, tuple) else b}


def case_memory(app, minutes=20):
    """Twenty minutes: a scene every 5 s, recordings started and stopped every half minute."""
    app.start()
    app.scene("Gameplay", 20)
    mb = lambda: sum(u[7] for u in meter.Snapshot(app.pid).use.values()) / 1e6
    first, most, order, on, k, t0 = mb(), 0, ["Just Chatting", "BRB", "Gameplay", "Starting Soon", "Ending", "Gameplay"], False, 0, time.time()
    while time.time() - t0 < minutes * 60:
        time.sleep(5)
        k += 1
        app.o.req("SetCurrentProgramScene", {"sceneName": order[k % len(order)]})
        if k % 6 == 0:
            on = not on
            app.o.req("StartRecord" if on else "StopRecord")
        most = max(most, mb())
    if on:
        app.o.req("StopRecord")
    app.scene("Gameplay", 45)
    last = mb()
    app.quit()
    return {"memory": {"start_mb": first, "most_mb": most, "end_mb": last, "grew_mb": last - first}}


def case_size(app):
    """On disk, as installed (a development bundle's Chromium is a link: not counted there)."""
    dist = os.path.join(ROOT, "target", "dist", "Lightair.app")
    path = "/Applications/OBS.app" if app.name == "obs" else dist if os.path.exists(dist) else "/Applications/Lightair.app"
    # (links aren't followed: a framework's would count it twice)
    kb = int(subprocess.run(["du", "-sk", path], capture_output=True, text=True).stdout.split()[0])
    return {"size": {"on_disk_mb": kb / 1024}}


# (case, seconds it takes in one app, whether every round does it)
CASES = {
    "size": (case_size, 1, False), "startup": (case_startup, 75, True), "live": (case_live, 290, True), "hevc": (case_hevc, 75, True), "desktop": (case_desktop, 135, True),
    "big": (case_big, 75, True), "fast": (case_fast, 75, True), "load": (case_load, 200, True), "quality": (case_quality, 150, True), "sync": (case_sync, 105, True),
    "memory": (case_memory, 1290, False),
}


def plan(n, cases=None):
    total = 0
    for name, (f, secs, every) in CASES.items():
        if cases and name not in cases:
            continue
        times = (n if every else 1) * 2
        total += times * secs
        print(f"{name:9} {secs / 60:5.1f} min an app, {times} times: {f.__doc__.split('.')[0].strip()}")
    print(f"\n{n} rounds: about {total / 60:.0f} minutes ({total / 3600:.1f} h). Both windows come to the front; in desktop and sync the game is full screen, and in sync it beeps.")
    return total


def rounds(n, cases=None):
    os.makedirs(R, exist_ok=True)
    plan(n, cases)
    prepare()
    t0 = time.time()
    # (the Mac stays awake while this runs, no longer)
    subprocess.Popen(["caffeinate", "-dims", "-w", str(os.getpid())])
    check = subprocess.Popen([CHECK, "serve", "--data", os.path.join(B, "stream-check")], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        with untouched():
            for a in APPS:
                if not built(a):
                    scenes(a).quit()
            same_preview()
            for i in range(n):
                for name, (f, _, every) in CASES.items():
                    if (cases and name not in cases) or (i and not every):
                        continue
                    # (the order turns round each time: the second to run finds the Mac warmer)
                    for a in APPS if i % 2 == 0 else APPS[::-1]:
                        one(a, name, i)
                        time.sleep(5)
    finally:
        check.terminate()
    print(f"took {(time.time() - t0) / 60:.0f} minutes")
    verdict()


def one(a, name, i=0):
    from whole import on_mains, wait_for_mains
    app = App(a)
    print(f"round {i + 1} {name} {a}", flush=True)
    try:
        wait_for_mains()
        out = CASES[name][0](app)
        if not on_mains()[0]:
            raise RuntimeError("mains power was lost during it: not counted")
    except Exception as e:
        import traceback
        traceback.print_exc()
        out = {name: {"error": repr(e)[:300]}}
        app.find()
        app.quit()
    for f in os.listdir(app.rec):  # (measured: the files aren't kept)
        with contextlib.suppress(OSError):
            os.remove(os.path.join(app.rec, f))
    os.makedirs(R, exist_ok=True)
    json.dump(out, open(os.path.join(R, f"{i}-{name}-{a}.json"), "w"), indent=1)
    print(json.dumps(out), flush=True)
    return out


# ------------------------------------------------------------------ the verdicts

# more is better; everything else: less is
MORE = {"ssim_db", "psnr_db", "sources_held"}
# said, not judged (equal by design, or neither better nor worse)
SAID = {"most_tried", "pictures", "mbps", "file_mbps", "file_fps", "start_mb", "threads", "error"}
# judged by its distance from none
ZERO = {"sound_after_picture_ms", "sync_drift_ms_per_min", "grew_mb"}
# differences smaller than these are nothing a person or a battery notices, whatever the spread
LEAST = {"window_s": 0.03, "ready_s": 0.03, "quit_s": 0.05, "start_s": 0.05, "stop_s": 0.05, "render_ms": 0.1, "mw": 5, "ginstr": 0.03, "gpu_ms": 5, "server_gpu_ms": 8, "server_cpu": 3,
         "media_cpu": 2, "wakes": 50, "mb": 20, "disk_kb": 10, "lost": 1, "file_lost": 0.5, "lost_per_min": 0.5, "repeated_per_min": 0.5, "sound_after_picture_ms": 5, "sync_spread_ms": 2,
         "sync_drift_ms_per_min": 1, "ssim_db": 0.1, "psnr_db": 0.1, "grew_mb": 20, "most_mb": 20, "end_mb": 20, "mb_after_3s": 20}


def judge(key, la, ob):
    """better, equal or worse for Lightair: worse or better only when every round of one app is past
    every round of the other, by more than nothing."""
    if key in SAID or not la or not ob:
        return ""
    if key in ZERO:
        la, ob = [abs(v) for v in la], [abs(v) for v in ob]
    if key in MORE:
        la, ob = [-v for v in la], [-v for v in ob]
    least = LEAST.get(key, 0)
    gap = statistics.median(ob) - statistics.median(la)
    if abs(gap) <= max(least, 0.02 * abs(statistics.median(ob))):
        return "equal"
    if len(la) < 2 or len(ob) < 2:
        return ("better" if gap > 0 else "WORSE") + " (one round)"
    if max(la) < min(ob):
        return "better"
    if min(la) > max(ob):
        return "WORSE"
    return "equal (within the noise)"


def verdict():
    seen = {}
    for f in sorted(os.listdir(R)):
        m = re.match(r"(\d+)-(\w+)-(lightair|obs)\.json$", f)
        if m:
            for case, values in json.load(open(os.path.join(R, f))).items():
                for k, v in values.items():
                    seen.setdefault((case, k), {}).setdefault(m[3], []).append(v)
    lines = ["| Case | Number | Lightair (spread) | OBS (spread) | Lightair is |", "|---|---|---|---|---|"]
    tally = {}

    def show(vs):
        vs = [v for v in vs if isinstance(v, (int, float)) and not (isinstance(v, float) and math.isnan(v))]
        if not vs:
            return "–", []
        n = 0 if statistics.median(vs) >= 100 else 1 if abs(statistics.median(vs)) >= 10 else 2
        return f"{statistics.median(vs):.{n}f} ({min(vs):.{n}f}–{max(vs):.{n}f})", vs

    for (case, k), by in seen.items():
        if k == "error":
            lines.append(f"| {case} | failed | {by.get('lightair', '')} | {by.get('obs', '')} | |")
            continue
        (a, la), (b, ob) = show(by.get("lightair", [])), show(by.get("obs", []))
        j = judge(k, la, ob)
        if j:
            tally[j.split(" ")[0]] = tally.get(j.split(" ")[0], 0) + 1
        lines.append(f"| {case} | {k} | {a} | {b} | {j} |")
    text = "\n".join(lines) + "\n\n" + ", ".join(f"{n} {k}" for k, n in tally.items()) + "\n"
    write(os.path.join(R, "verdict.md"), text)
    print(text)


# ------------------------------------------------------------------ getting ready

def reference():
    """The game's own frames, made one by one (`--lockstep`: the same every time), as a film: 20 s of
    the asteroid belt. (Opens the game in a window for a few minutes, once.)"""
    ref, d = os.path.join(M, "reference.mov"), os.path.join(B, "stills")
    if os.path.exists(ref):
        return
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    times = ",".join(f"{2 + i / 60:.4f}" for i in range(1200))
    subprocess.run([GAME, "-screen-width", "1920", "-screen-height", "1080", "-screen-fullscreen", "0", "-logFile", d + "/player.log", "--seed", "1", "--fps", "60", "--lockstep",
                    "--leg", "belt", "--duration", "24", "--overlay", "--no-audio", "--stills", d, "--stills-at", times], check=True)
    made = sorted(f for f in os.listdir(d) if f.endswith(".png"))
    if len(made) < 600:
        sys.exit(f"the game made {len(made)} stills, not 1200: see {d}")
    lst = "".join(f"file '{d}/{f}'\nduration 0.0166667\n" for f in made)
    write(d + "/list.txt", lst)
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-r", "60", "-f", "concat", "-safe", "0", "-i", d + "/list.txt", "-vf", "scale=1920:1080:out_color_matrix=bt709:out_range=tv,format=yuv420p",
                    "-r", "60", "-c:v", "libx264", "-preset", "medium", "-crf", "6", "-g", "60", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", ref], check=True)
    b = barcode(ref)
    if not isinstance(b, tuple):
        sys.exit("the reference film's barcode can't be read")
    json.dump(b[1], open(os.path.join(M, "reference.json"), "w"))
    shutil.rmtree(d)


def copies():
    """What both apps run from: OBS's copy and home, Lightair's home, the media."""
    import whole
    whole.prepare()
    if not os.path.exists(OBS_APP):
        os.makedirs(os.path.dirname(OBS_APP), exist_ok=True)
        # (cloned: no space taken, its signature kept)
        subprocess.run(["cp", "-cR", "/Applications/OBS.app", OBS_APP], check=True)
    obs_home()
    os.makedirs(LA_HOME, exist_ok=True)


def prepare():
    copies()
    reference()


def scenes(a):
    """The scenes, made once in each app (their windows open for a moment)."""
    app = App(a)
    app.launch()
    try:
        app.connect()
        app.find()
        time.sleep(3)
        build(app)
        time.sleep(2)
    except BaseException:
        app.find()
        app.quit()
        raise
    print(a, "scenes:", [s["sceneName"] for s in app.o.req("GetSceneList")["scenes"]])
    return app


def built(a):
    """Whether the scenes were made in it."""
    path = f"{OBS_CFG}/basic/scenes/Bench.json" if a == "obs" else os.path.join(LA_WS, "workspace.json")
    if not os.path.exists(path):
        return False
    if a == "obs":
        return '"Game Picture"' in open(path).read()
    return any('"Reference"' in open(os.path.join(LA_WS, "scenes", f)).read() for f in os.listdir(os.path.join(LA_WS, "scenes")))


def prove():
    """OBS once, briefly, from its own home: what it read, what it wrote, its settings as asked for."""
    copies()
    with untouched():
        app = App("obs").start() if built("obs") else scenes("obs")
        app.scene("Gameplay", 3)
        w = app.window()
        if w:
            subprocess.run(["screencapture", "-x", "-o", f"-l{w}", os.path.join(B, "obs-window.png")])
        held = subprocess.run(["lsof", "-p", ",".join(map(str, meter.tree(app.pid))), "-Fn"], capture_output=True, text=True).stdout.splitlines()
        paths = sorted({l[1:] for l in held if l.startswith("n/Users/")})
        theirs = [p for p in paths if p.startswith((OWNER, OWNER_PREFS))]
        ours = [p for p in paths if p.startswith(OBS_HOME)]
        v = app.o.req("GetVideoSettings")
        print("quit in", round(app.quit() or -1, 2), "s")
    log = max((os.path.join(OBS_CFG, "logs", f) for f in os.listdir(OBS_CFG + "/logs")), key=os.path.getmtime)
    text = open(log, errors="ignore").read()
    print("open files in your OBS settings:", theirs or "none")
    print("open files in the benchmark's:", len(ours))
    print("paths in its log that are yours:", sorted(set(re.findall(re.escape(OWNER) + r"[^\s\"]*", text))) or "none")
    print("video:", v["baseWidth"], v["baseHeight"], v["fpsNumerator"], "| renderer:", (re.search(r"Initializing (OpenGL|Metal)[^\n]*", text) or [""])[0], "| log:", log)
    print("modules:", re.findall(r"^\d.*?: +([\w-]+\.(?:plugin|so))$", text, re.M)[:40])


if __name__ == "__main__":
    a = sys.argv[1:]
    if a[:1] == ["prepare"]:
        prepare()
    elif a[:1] == ["prove"]:
        prove()
    elif a[:1] == ["plan"]:
        plan(int(a[1]) if len(a) > 1 else 3)
    elif a[:1] == ["rounds"]:
        rounds(int(a[1]), a[2].split(",") if len(a) > 2 else None)
    elif a[:1] == ["verdict"]:
        verdict()
    elif a[:1] == ["case"]:
        with untouched():
            one(a[1], a[2])
    elif a[:1] == ["whole"]:
        import whole
        whole.whole(a[1], a[2].split(",") if len(a) > 2 else None)
    else:
        sys.exit(__doc__)
