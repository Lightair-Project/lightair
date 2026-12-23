"""The whole app measured on its own, in one run (`bench.py whole TAG [part,part…]`): starting and
quitting, at rest, live and what each thing adds, recording and streaming, the Editor, the
Library, memory over time, size on disk. Results: target/bench/whole-TAG.json and a table.

It drives a test copy of the release bundle (`cargo xtask bundle --release`: a copy with the test
hooks) that has a home folder of its own, made-up screens and cameras, no sound output and no
Keychain; the window is raised without taking the keyboard. Nothing of yours is read or changed.
It refuses to start, and waits, while a Lightair or OBS of yours runs."""
import calendar, json, os, random, re, shutil, statistics, subprocess, sys, time, uuid

import meter
from obsws import Rpc

TOOLS = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(TOOLS))
B = os.environ.get("LIGHTAIR_BENCH_DIR", os.path.join(ROOT, "target", "bench"))
M = os.path.join(B, "media")
APP = os.environ.get("LIGHTAIR_APP", os.path.join(ROOT, "target", "release", "Lightair.app"))
W = os.path.join(B, "whole")
PORT, PASSWORD = 4467, "lightair-bench"
STARTS = {"copies": 0}
UTC = lambda s: calendar.timegm(time.strptime(s[:19], "%Y-%m-%dT%H:%M:%S")) + float("0." + s[20:26])


def yours():
    """Whether a Lightair or OBS that isn't this harness's runs."""
    out = subprocess.run(["ps", "-A", "-o", "command="], capture_output=True, text=True).stdout
    return [l for l in out.splitlines() if l.startswith(("/Applications/Lightair.app/Contents/MacOS/lightair", "/Applications/OBS.app/Contents/MacOS/OBS"))]


def wait_for_yours():
    while yours():
        print("waiting: your own Lightair or OBS is running", flush=True)
        time.sleep(30)


def on_mains():
    """(on mains power, the battery's charge). A Mac without a battery: always, full."""
    out = subprocess.run(["pmset", "-g", "batt"], capture_output=True, text=True).stdout
    charge = re.search(r"(\d+)%", out)
    return "AC Power" in out, int(charge[1]) if charge else 100


def wait_for_mains(least=20):
    """Nothing is measured on battery or on a nearly empty one: the same work costs another amount there,
    so two runs couldn't be compared, and a Mac that runs out stops in the middle."""
    said = False
    while True:
        mains, charge = on_mains()
        if mains and charge >= least:
            return
        if not said:
            print(f"waiting: mains power and {least}% charge are needed (now {'mains' if mains else 'battery'}, {charge}%)", flush=True)
            said = True
        time.sleep(30)


# ------------------------------------------------------------------ workspaces

def ident(n):
    return str(uuid.uuid5(uuid.NAMESPACE_URL, "whole-" + n))


def workspace(name, scenes, sources, tracks=(), size=(1920, 1080), fps=60, clips=False):
    """Writes W/NAME.lightair. scenes: [(name, [(source, x, y, w, h)])]; sources: {name: (kind,
    settings, effects)}."""
    out = os.path.join(W, name + ".lightair")
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(out + "/scenes")
    os.makedirs(out + "/journal")
    canvas = ident("canvas")

    def lay(x, y, w, h):
        return dict(x=x, y=y, width=w, height=h, rotation=0.0, crop=dict(left=0, top=0, right=0, bottom=0), fit="Fit", visible=True, opacity=1.0)

    def put(path, value):
        with open(os.path.join(out, path), "w") as f:
            json.dump(value, f, indent=1)

    made = []
    for n, objects in scenes:
        made.append(dict(id=ident("scene " + n), name=n, objects=[
            dict(id=ident(f"{n} {o[0]}"), name=o[0], source=ident(o[0]), layouts={canvas: lay(*o[1:])}, locked=False) for o in objects]))
        put(f"scenes/{made[-1]['id']}.json", made[-1])
    put("sources.json", [dict(id=ident(n), name=n, kind=k, settings=s, effects=[
        dict(id=ident(n + kind), name=kind, kind=kind, enabled=True, settings=es) for kind, es in fx]) for n, (k, s, fx) in sources.items()])
    put("audio.json", [dict(id=ident("track " + t), name=t, source=ident(t), volume_db=-20.0 if t == "Music" else 0.0, muted=False, cue=False,
                            effects=[], record_raw=True, record=False) for t in tracks])
    put("outputs.json", dict(
        recording=dict(folder=os.path.join(W, "rec"), container="mp4", bitrate_kbps=12000, canvas=None, encoder="h264", height=None, audio_kbps=192,
                       split_minutes=None, disk_warn_minutes=15, stop_when_full=True, multitrack=False, audio_only=False, multitrack_format="pcm24", raw=False),
        destinations=[], stream_bitrate_kbps=6000, clips=dict(enabled=clips, seconds=30, canvas=None), reconnect=dict(retries=20, delay_s=2),
        virtual_camera=dict(scene=None, canvas=None)))
    put("workspace.json", dict(formatVersion=4, id=ident("ws " + name), name=name,
        canvases=[dict(id=canvas, name="Landscape", width=size[0], height=size[1], fps_num=fps, fps_den=1)],
        program=made[0]["id"], scenes=[s["id"] for s in made], transition=dict(kind="Fade", duration_ms=300, direction="left")))
    return out


def film(name, sound=True):
    return ("ffmpeg_source", dict(local_file=os.path.join(M, name), is_local_file=True, looping=True, restart_on_activate=False), [])


def page(name, w, h):
    return ("lightair_web", dict(url="file://" + os.path.join(M, name), width=w, height=h, fps=30, fps_custom=True), [])


def words(text, size):
    return ("text_ft2_source_v2", dict(text=text, font=dict(face="Helvetica Neue", size=size, flags=1, style="Bold"), color1="#FFFFFF"), [])


FULL = (0, 0, 1920, 1080)
SOURCES = {
    "Background": ("image_source", dict(file=os.path.join(M, "background.png")), []),
    "Tint": ("color_source_v3", dict(color="#000000", width=1920, height=1080), []),
    "Gameplay": film("gameplay.mp4"),
    "Webcam": film("webcam.mp4"),
    "Frame": ("image_source", dict(file=os.path.join(M, "camframe.png")), []),
    "Logo": ("image_source", dict(file=os.path.join(M, "logo.png")), []),
    "Alerts": page("alerts.html", 1920, 1080),
    "Chat": page("chat.html", 400, 800),
    "Title": words("LIVE: Benchmark Stream", 64),
    "Big": words("Starting Soon", 120),
    "Music": film("music.m4a"),
    "Mic": film("mic.m4a"),
    "Screen": ("lightair_screen", dict(mode=0, display="test:0,0,1920x1080", fps=60), []),
    "Camera": ("lightair_camera", dict(device="test:0,0,1280x720", fps=60), []),
    "Looks": film("gameplay2.mp4"),
    "Face": film("face.mp4"),
    "Blurred": (*film("face2.mp4")[:2], [("lightair_face_blur", dict(style=0, strength=0.5, grow=0.2))]),
}
CAM = [("Webcam", 1400, 770, 480, 270), ("Frame", 1380, 750, 520, 310), ("Logo", 40, 40, 120, 120), ("Title", 40, 980, 900, 80)]
OVER = [("Chat", 1480, 60, 400, 640), ("Alerts", *FULL)]
SOUND = [("Mic", 0, 0, 16, 16), ("Music", 0, 0, 16, 16)]
SIX = [
    ("Gameplay", [("Gameplay", *FULL)] + CAM + OVER),
    ("Desktop", [("Screen", *FULL)] + CAM + OVER),
    ("Just Chatting", [("Background", *FULL), ("Webcam", 80, 140, 1280, 720), ("Chat", 1420, 140, 440, 800), ("Title", 80, 900, 900, 80), ("Alerts", *FULL)]),
    ("Starting Soon", [("Background", *FULL), ("Logo", 760, 160, 400, 400), ("Big", 620, 640, 900, 160), ("Alerts", *FULL)]),
    ("BRB", [("Background", *FULL), ("Gameplay", 1200, 80, 640, 360), ("Logo", 760, 160, 400, 400), ("Big", 600, 640, 900, 160)]),
    ("Ending", [("Background", *FULL), ("Logo", 760, 160, 400, 400), ("Big", 520, 640, 900, 160)]),
]
SIX = [(n, o + SOUND) for n, o in SIX]
ADDS = [
    ("Still", [("Background", *FULL), ("Logo", 760, 160, 400, 400)]),
    ("+ text", [("Background", *FULL), ("Big", 620, 640, 900, 160), ("Title", 40, 980, 900, 80)]),
    ("+ video file", [("Gameplay", *FULL)]),
    ("+ web page", [("Background", *FULL), ("Alerts", *FULL)]),
    ("+ screen", [("Screen", *FULL)]),
    ("+ camera", [("Camera", *FULL)]),
    ("+ effects", [("Looks", *FULL)]),
    ("face film", [("Face", *FULL)]),
    ("+ Face blur", [("Blurred", *FULL)]),
]


def six(**k):
    used = {o[0] for _, s in SIX for o in s} | {"Music", "Mic"}
    return workspace("six", SIX, {n: v for n, v in SOURCES.items() if n in used}, ("Music", "Mic"), **k)


def fifty():
    sources, scenes = {}, []
    for i in range(50):
        sources |= {f"Picture {i}": SOURCES["Background"], f"Words {i}": words(f"Scene {i}", 90), f"Film {i}": film("webcam.mp4"),
                    f"Page {i}": page("chat.html", 400, 800), f"Badge {i}": SOURCES["Logo"]}
        scenes.append((f"Scene {i}", [(f"Picture {i}", *FULL), (f"Film {i}", 80, 140, 1280, 720), (f"Page {i}", 1420, 140, 440, 800),
                                      (f"Badge {i}", 40, 40, 120, 120), (f"Words {i}", 80, 900, 900, 80)]))
    return workspace("fifty", scenes, sources | {"Music": SOURCES["Music"]}, ("Music",))


# ------------------------------------------------------------------ a copy of the app

class Copy:
    """One running test copy. `driver`: takes the check driver's commands (it looks for them four
    times a second, so what must be close to nothing is measured without)."""

    last = None

    def __init__(self, ws, home="home", driver=True, **env):
        wait_for_yours()
        wait_for_mains()
        Copy.last = self
        self.home = os.path.join(W, home)
        os.makedirs(self.home, exist_ok=True)
        self.file, self.logfile = os.path.join(W, "check.txt"), os.path.join(W, "app.log")
        open(self.file, "w").close()
        e = dict(os.environ, HOME=self.home, LIGHTAIR_PROJECT=ws, LIGHTAIR_NO_KEYCHAIN="1", LIGHTAIR_PIAIR="0", LIGHTAIR_STARTER="plain", LIGHTAIR_LOG="info",
                 LIGHTAIR_BACKGROUND="1", LIGHTAIR_REMOTE_PORT=str(PORT), LIGHTAIR_REMOTE_PASSWORD=PASSWORD, LIGHTAIR_UI_FRAMES="1", LIGHTAIR_SOUND_NOWHERE="1",
                 LIGHTAIR_TEST_INPUT="1", LIGHTAIR_WINDOW="1440x900", **env)
        if driver:
            e |= dict(LIGHTAIR_OPEN="check-driver", LIGHTAIR_CHECK_FILE=self.file)
        self.driver = driver
        self.t0 = time.time()
        STARTS["copies"] += 1
        self.p = subprocess.Popen([APP + "/Contents/MacOS/lightair"], env=e, stdout=open(self.logfile, "w"), stderr=subprocess.STDOUT, start_new_session=True)
        self.pid = self.p.pid
        self.rpc = None

    def log(self, since=0):
        with open(self.logfile, "rb") as f:
            f.seek(since)
            return re.sub(r"\x1b\[[0-9;]*m", "", f.read().decode(errors="ignore"))

    def at(self):
        return os.path.getsize(self.logfile)

    def said(self, rx, wait=10.0, since=0):
        """When the log says it (seconds since the start), or None."""
        until = time.time() + wait
        while True:
            for l in self.log(since).splitlines():
                if re.search(rx, l) and l[:2] == "20":
                    return UTC(l) - self.t0
            if time.time() > until or self.p.poll() is not None:
                return None
            time.sleep(0.02)

    def ready(self, wait=60.0):
        until = time.time() + wait
        while time.time() < until and self.p.poll() is None:
            try:
                self.rpc = Rpc(port=PORT, password=PASSWORD, timeout=60)
                self.api("state.get")
                return time.time() - self.t0
            except Exception:
                self.rpc = None
                time.sleep(0.02)
        raise RuntimeError("the copy never answered:\n" + self.log()[-1500:])

    def api(self, method, **params):
        return self.rpc.call(method, params)

    def do(self, line, wait=20.0):
        """A check driver's command, once it's run."""
        since = self.at()
        with open(self.file, "a") as f:
            f.write(line + "\n")
        if self.said(re.escape("CHECK done " + line), wait, since) is None:
            print("not done in time:", line, flush=True)

    def gone(self, wait=20.0):
        """Asked to quit, as ⌘Q or the Dock would: the seconds it took."""
        t = time.time()
        subprocess.run([os.path.join(B, "appquit"), str(self.pid)], capture_output=True)
        try:
            self.p.wait(wait)
            took = time.time() - t
        except subprocess.TimeoutExpired:
            self.p.kill()
            took = None
        if self.rpc:
            self.rpc.s.close()
        time.sleep(1.5)
        return took

    def picture(self, name):
        w = subprocess.run([os.path.join(B, "winup"), str(self.pid)], capture_output=True, text=True).stdout.strip()
        if w:
            os.makedirs(os.path.join(W, "pictures"), exist_ok=True)
            subprocess.run(["screencapture", "-x", "-o", f"-l{w}", os.path.join(W, "pictures", name + ".png")])

    def measure(self, secs, during=None):
        """The app over `secs`: `meter.measure`, the show's frames and the window's draws."""
        s0, mark, t = self.api("stats.get"), self.at(), time.time()
        out = meter.measure(self.pid, secs, during)
        s1, dt = self.api("stats.get"), time.time() - t
        out["fps"] = (s1["total_frames"] - s0["total_frames"]) / dt
        out["late"] = s1["lagged_frames"] - s0["lagged_frames"]
        out["skipped"] = s1["output_skipped_frames"] - s0["output_skipped_frames"]
        out["render_ms"] = s1["frame_time_ms"]
        out |= self.window(mark, dt)
        return out

    def window(self, mark, dt):
        """What the window did since `mark` in the log: draws a second, the UI thread's work."""
        text = self.log(mark)
        draws = sum(int(n) for n in re.findall(r"UI frames/s:.*?window (\d+)", text))
        u = re.findall(r"UI thread wakes=(\d+) busy_ms=\"?([\d.]+)\"? longest_ms=\"?([\d.]+)\"? over_8=(\d+)", text)
        return dict(draws=draws / dt, ui_wakes=sum(int(x[0]) for x in u) / dt, ui_ms=sum(float(x[1]) for x in u) / dt,
                    ui_longest=max([float(x[2]) for x in u] or [0]), ui_over_8=sum(int(x[3]) for x in u),
                    log_lines=len([l for l in text.splitlines() if "UI " not in l and "CHECK" not in l]) / dt)


# ------------------------------------------------------------------ the parts

RESULTS = {}
SHOW = [("mw", "mW", 0), ("ginstr", "G instr/s", 2), ("cpu", "CPU %", 1), ("gpu_ms", "GPU ms/s", 0), ("mb", "MB", 0), ("wakes", "wakes/s", 0), ("render_ms", "render ms", 2),
        ("fps", "fps", 1), ("late", "late", 0), ("skipped", "skipped", 0), ("draws", "draws/s", 1), ("ui_ms", "UI ms/s", 0), ("ui_longest", "UI longest", 0),
        ("server_cpu", "server CPU %", 0), ("server_gpu_ms", "server GPU", 0), ("media_cpu", "media CPU %", 0), ("disk_kb", "disk kB/s", 0), ("threads", "threads", 0)]


def keep(part, name, value):
    RESULTS.setdefault(part, {})[name] = value
    if "mw" in value:
        print(f"{part:9} {name:26}", " ".join(f"{label} {value.get(k, 0) or 0:.{n}f}" for k, label, n in SHOW), flush=True)
    else:
        print(f"{part:9} {name:26}", json.dumps(value), flush=True)


def start_part(n=4):
    """Starting and quitting: an empty workspace, the six scenes, fifty scenes; and the six opened
    again two seconds after quitting (macOS's own services are then still closing down)."""
    shutil.rmtree(os.path.join(W, "home-start"), ignore_errors=True)
    for name, ws in (("empty", workspace("empty", [("Scene", [])], {})), ("six scenes", six()), ("fifty scenes", fifty()), ("again after 2 s", six())):
        runs = []
        for i in range(n + 1):
            c = Copy(ws, "home-start", driver=False)
            ready = c.ready()
            r = dict(window=c.said("window open"), picture=c.said("first live picture", 6), ready=ready)
            time.sleep(3)
            r["mb"] = sum(u[7] for u in meter.Snapshot(c.pid).use.values()) / 1e6
            slow = re.findall(r"slow engine job ms=(\d+)", c.log())
            r["slow_job"] = max([int(x) for x in slow] or [0])
            r["quit"] = c.gone()
            time.sleep(0.5 if name.startswith("again") else 11)
            if i:  # (the first warms the disk up)
                runs.append(r)
        if runs:
            shutil.copy(c.logfile, os.path.join(W, f"start-{name.split()[0]}.log"))
        keep("start", name, {k: round(statistics.median([r[k] for r in runs if r[k] is not None] or [-1]), 3) for k in runs[0]} | {"runs": runs})


def rest_part(secs=15):
    """At rest: a scene where nothing moves, on each screen, then hidden, then only the icon."""
    ws = workspace("still", [ADDS[0]], {n: SOURCES[n] for n in ("Background", "Logo")})
    keep("rest", "(no copy running)", meter.measure(os.getpid(), 10))
    c = Copy(ws, "home-rest")
    c.ready()
    c.do("raise")
    time.sleep(10)
    keep("rest", "Live, still scene", c.measure(secs))
    c.do("editor")
    c.api("editor.projects.new", name="Rest")
    time.sleep(6)
    keep("rest", "Editor, empty project", c.measure(secs))
    c.do("library-newest none")
    time.sleep(5)
    keep("rest", "Library", c.measure(secs))
    c.do("live")
    time.sleep(3)
    c.do("minimise")
    time.sleep(6)
    keep("rest", "minimised", c.measure(secs))
    c.do("unminimise")
    c.do("raise")
    time.sleep(3)
    c.do("quick close-main")
    time.sleep(8)
    keep("rest", "only the menu bar icon", c.measure(secs * 2))
    c.gone()
    # and a show with sound, as most have: its mixer goes on
    c = Copy(workspace("still-sound", [("Still", ADDS[0][1] + SOUND)], {n: SOURCES[n] for n in ("Background", "Logo", "Music", "Mic")}, ("Music", "Mic")), "home-rest")
    c.ready()
    c.do("raise")
    time.sleep(10)
    keep("rest", "Live, still, with sound", c.measure(secs))
    c.do("quick close-main")
    time.sleep(8)
    keep("rest", "menu bar icon, with sound", c.measure(secs * 2))
    c.gone()
    # the same with nothing opened first and no driver looking for commands
    c = Copy(ws, "home-rest", driver=False)
    c.ready()
    time.sleep(10)
    keep("rest", "Live, no driver", c.measure(secs))
    c.gone()


def live_part(secs=12):
    """Live: Gameplay, then what each thing adds to a still scene."""
    os.makedirs(os.path.join(W, "rec"), exist_ok=True)
    used = {o[0] for _, s in ADDS + SIX for o in s} | {"Music", "Mic"}
    ws = workspace("adds", SIX[:3] + ADDS, {n: SOURCES[n] for n in SOURCES if n in used}, ("Music", "Mic"))
    c = Copy(ws, "home-live")
    c.ready()
    for kind in ("fx.vignette", "fx.grain", "fx.glow"):
        try:
            c.api("effects.add", source="Looks", kind=kind)
        except Exception as e:
            print("no effect", kind, e)
    c.do("raise")
    time.sleep(12)

    def on(name, label=None, settle=4, secs=secs, during=None, part="live"):
        c.api("scene.switch", scene=name)
        time.sleep(settle)
        keep(part, label or name, c.measure(secs, during))

    on("Gameplay", secs=20)
    c.picture("live-gameplay")
    on("Desktop", "Desktop (made-up screen)", secs=20)
    for name, _ in ADDS:
        on(name)
    names = ["Still", "+ text"]
    on("Still", "transitions, one a second", during=lambda k: c.api("scene.switch", scene=names[k % 2]))
    c.api("scene.switch", scene="Gameplay")
    c.do("minimise")
    time.sleep(4)
    keep("live", "Gameplay, window minimised", c.measure(secs))
    c.do("unminimise")
    c.do("raise")
    c.do("add-vertical")
    on("Gameplay", "Gameplay, two canvases")
    c.api("history.undo")
    c.gone()


def outputs_part(secs=20):
    """Recording, recording with Raw, streaming to Stream Check, all at once; every file's frames."""
    rec = os.path.join(W, "rec")
    shutil.rmtree(rec, ignore_errors=True)
    os.makedirs(rec)
    c = Copy(six(clips=False), "home-live")
    c.ready()
    c.do("raise")
    check = subprocess.Popen([os.path.join(ROOT, "../stream-check/target/release/stream-check"), "serve", "--data", os.path.join(W, "stream-check")],
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    c.do("soak-dest rtmp://localhost:1935/open bench")
    time.sleep(10)

    def files():
        out = []
        for d, _, fs in os.walk(rec):
            for f in fs:
                if f.endswith((".mp4", ".mov")):
                    out.append(probe(os.path.join(d, f)) | {"file": os.path.relpath(os.path.join(d, f), rec)})
        shutil.rmtree(rec)
        os.makedirs(rec)
        return out

    def recorded(label, **settings):
        c.do("recording-settings " + json.dumps(settings))
        c.api("record.start")
        time.sleep(4)
        v = c.measure(secs)
        t = time.time()
        c.api("record.stop")
        while c.api("record.status").get("state") not in ("idle", "stopped", None) and time.time() - t < 20:
            time.sleep(0.1)
        v["stop_s"] = round(time.time() - t, 2)
        time.sleep(4)
        v["files"] = files()
        keep("outputs", label, v)
        for f in v["files"]:
            print("          ", f, flush=True)

    c.api("scene.switch", scene="Gameplay")
    time.sleep(4)
    keep("outputs", "nothing running", c.measure(secs))
    recorded("record H.264", encoder="h264", raw=False)
    recorded("record HEVC", encoder="hevc", raw=False)
    c.api("scene.switch", scene="Desktop")
    time.sleep(2)
    recorded("record Raw (Desktop)", encoder="h264", raw=True)
    c.do("recording-settings " + json.dumps(dict(encoder="h264", raw=False)))
    c.api("scene.switch", scene="Gameplay")
    c.api("stream.start")
    time.sleep(6)
    keep("outputs", "stream", c.measure(secs))
    recorded("stream and record", encoder="h264", raw=False)
    c.api("scene.switch", scene="Desktop")
    recorded("stream and record Raw", encoder="h264", raw=True)
    c.api("stream.stop")
    time.sleep(2)
    try:
        say = subprocess.run([os.path.join(ROOT, "../stream-check/target/release/stream-check"), "report", "latest", "--summary", "--data", os.path.join(W, "stream-check")],
                             capture_output=True, text=True, timeout=20).stdout
        keep("outputs", "stream check says", {"report": say.strip()[:1500]})
    finally:
        check.terminate()
    c.gone()


def probe(path):
    """A file's pictures: how many, lost (a gap) and repeated or early ones, by their times."""
    r = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time:stream=avg_frame_rate,width,height,codec_name",
                        "-of", "json", path], capture_output=True, text=True)
    v = json.loads(r.stdout or "{}")
    s = (v.get("streams") or [{}])[0]
    t = sorted(float(p["pts_time"]) for p in v.get("packets", []) if "pts_time" in p)
    if len(t) < 3:
        return {"frames": len(t)}
    step = statistics.median(b - a for a, b in zip(t, t[1:]))
    lost = sum(round((b - a) / step) - 1 for a, b in zip(t, t[1:]) if b - a > step * 1.5)
    return dict(codec=s.get("codec_name"), size=f"{s.get('width')}x{s.get('height')}", frames=len(t), fps=round(1 / step, 2), lost=lost,
                mbps=round(os.path.getsize(path) * 8 / max(0.1, t[-1] - t[0]) / 1e6, 1))


def played(c, label, secs=8, part="editor"):
    c.api("editor.seek", at_ms=2000)
    time.sleep(1)
    mark = c.at()
    c.api("editor.command", command="play")
    time.sleep(1)
    v = c.measure(secs)
    c.api("editor.command", command="play")
    c.said("Editor: played", 3, mark)
    m = re.search(r"Editor: played ms=(\d+) due=(\d+) made=(\d+) dropped=(\d+) drawn=(\d+)", c.log(mark))
    v |= dict(zip(("ms", "due", "made", "dropped", "drawn"), map(int, m.groups()))) if m else {}
    keep(part, label, v)
    if m:
        print("           ", m[0], flush=True)


def exported(c, label, preset=None):
    mark = time.time()
    a = meter.Snapshot(c.pid)
    c.api("editor.export.start", folder=os.path.join(W, "exports"), **({"preset": preset} if preset else {}))
    while c.api("editor.export.status")["running"] and time.time() - mark < 240:
        time.sleep(0.25)
    took = time.time() - mark
    e = meter.between(a, meter.Snapshot(c.pid))
    last = c.api("editor.export.status")["last"]
    f = probe(last["file"]) if last and "file" in last else {"error": last}
    keep("export", label, dict(seconds=round(took, 1), times_real=round(f.get("frames", 0) / max(1, f.get("fps", 60)) / took, 2), fps=round(f.get("frames", 0) / took),
                               joules=round(e["mw"] * took / 1000, 1), mb=round(e["mb"]), **{"file": f}))
    c.do("editor-close-sheets")


def quiet(c, label, most=150):
    """How long the work after opening goes on (filmstrips, waveforms), and what it takes."""
    a, t = meter.Snapshot(c.pid), time.time()
    last = a
    while time.time() - t < most:
        time.sleep(1.5)
        now = meter.Snapshot(c.pid)
        if meter.between(last, now)["mw"] < 150:
            break
        last = now
    e = meter.between(a, last)
    keep("editor", label, dict(seconds=round(last.t - t, 1), joules=round(e["mw"] * (last.t - a.t) / 1000, 1)))


def editor_part():
    """The Editor: a long raw recording, a project of 300 clips; seeks, playing, the timeline
    dragged and zoomed, exports, memory after opening and closing projects."""
    raw = os.path.join(W, "time.lightair")
    ws = raw if os.path.exists(raw + "/recordings/index.json") else workspace("edit", [ADDS[0]], {n: SOURCES[n] for n in ("Background", "Logo")})
    c = Copy(ws, "home-time" if ws == raw else "home-edit")
    c.ready()
    c.do("raise")
    time.sleep(5)
    c.do("editor")
    time.sleep(2)

    def seeks(label, length, n=12, seed=7):
        r, took = random.Random(seed), []
        for _ in range(n):
            mark = c.at()
            c.api("editor.seek", at_ms=int(r.uniform(0.02, 0.98) * length))
            if c.said("Editor: the picture sought", 6, mark) is not None:
                took.append(int(re.search(r"picture sought ms=(\d+)", c.log(mark))[1]))
            time.sleep(0.1)
        keep("editor", label, dict(median_ms=statistics.median(took or [-1]), worst_ms=max(took or [-1]), answered=len(took), of=n))

    def moved(label, lines, wait):
        mark, t = c.at(), time.time()
        for l in lines:
            c.do(l)
            time.sleep(wait)
        time.sleep(1)
        v = c.window(mark, time.time() - t)
        keep("editor", label, v)

    if ws == raw:
        items = json.load(open(raw + "/recordings/index.json"))["items"]
        takes = [i for i in items if i["kind"] == "studio_take"]
        if takes:
            take = max(takes, key=lambda i: i.get("duration_ms") or 0)
            c.api("editor.projects.new", name="Long take")
            mark, t = c.at(), time.time()
            c.api("editor.media.add", item=take["id"], at_ms=0)
            while not c.api("editor.timeline.get").get("tracks") or not any(t_.get("clips") for t_ in c.api("editor.timeline.get")["tracks"]):
                if time.time() - t > 60:
                    break
                time.sleep(0.05)
            keep("editor", "a long raw recording opened", dict(seconds=round(time.time() - t, 2), minutes=round((take.get("duration_ms") or 0) / 60000, 1)))
            c.picture("editor-take")
            quiet(c, "long recording, until it's at rest")
            keep("editor", "at rest on it", c.measure(12))
            seeks("seeks in it", take.get("duration_ms") or 60000)
            played(c, "playing it")

    # three hundred clips
    c.api("editor.projects.new", name="Many clips", size=[1920, 1080], fps=60)
    for i in range(6):
        c.api("editor.media.add", file=os.path.join(M, f"piece-{i}.mp4"))
    t = time.time()
    while len(c.api("editor.media.list").get("media", [])) < 6 and time.time() - t < 20:
        time.sleep(0.1)
    ids = [m["id"] for m in c.api("editor.media.list")["media"]]
    t, each = time.time(), []
    for i in range(300 - len(ids)):
        s = time.time()
        c.api("editor.clip.add", media=ids[i % len(ids)])
        each.append((time.time() - s) * 1000)
    keep("editor", "300 clips added", dict(first_ms=round(statistics.median(each[:20]), 1), last_ms=round(statistics.median(each[-20:]), 1), worst_ms=round(max(each), 1)))
    many = c.api("editor.projects.list")
    s = time.time()
    c.api("editor.timeline.get")
    keep("editor", "timeline read", dict(ms=round((time.time() - s) * 1000, 1)))
    c.api("editor.command", command="zoom-fit")
    quiet(c, "300 clips, until at rest")
    c.picture("editor-many")
    keep("editor", "300 clips, at rest", c.measure(12))
    seeks("300 clips, seeks", 300 * 3900)
    played(c, "300 clips, playing")
    moved("300 clips, scrubbing", ["mouse-drag 420,640>1300,640", "mouse-drag 1300,640>500,640"], 0.6)
    moved("300 clips, zooming", ["wheel 800,740 6 60 cmd", "wheel 800,740 -6 60 cmd"], 1.2)
    c.api("editor.command", command="zoom-fit")
    for _ in range(4):
        c.api("editor.command", command="zoom-in")
    time.sleep(3)
    c.picture("editor-zoomed")
    moved("300 clips, scrolling", ["wheel 800,740 -30 60 shift", "wheel 800,740 30 60 shift"], 1.2)
    moved("300 clips, a clip dragged", ["mouse-drag 700,740>900,740"], 0.6)
    c.api("editor.undo")
    for cmd in ("split", "undo"):
        s = time.time()
        c.api("editor.command", command=cmd) if cmd != "undo" else c.api("editor.undo")
        keep("editor", f"300 clips, {cmd}", dict(ms=round((time.time() - s) * 1000, 1)))

    # projects opened and closed
    before = meter.measure(c.pid, 2)["mb"]
    everyone = [p["id"] for p in many.get("projects", [])] or []
    for _ in range(4):
        for p in everyone:
            c.api("editor.projects.open", project=p)
            time.sleep(1.5)
    c.do("live")
    time.sleep(10)
    keep("editor", "memory", dict(before_mb=round(before), after_mb=round(meter.measure(c.pid, 2)["mb"]), opened=4 * len(everyone)))
    c.gone()


def export_part():
    """A cut of short films played and exported: a minute at 1080p60, half a minute at a MacBook
    Pro's own size."""
    c = Copy(workspace("edit", [ADDS[0]], {n: SOURCES[n] for n in ("Background", "Logo")}), "home-edit")
    c.ready()
    c.do("raise")
    c.do("editor")
    time.sleep(3)
    for name, w, h, n in (("1080p60", 1920, 1080, 15), ("3024x1964 at 60", 3024, 1964, 8)):
        c.api("editor.projects.new", name="Export " + name, size=[w, h], fps=60)
        for i in range(n):
            c.api("editor.media.add", file=os.path.join(M, f"piece-{i % 6}.mp4"))
            time.sleep(0.4)
        time.sleep(4)
        played(c, f"playing a cut, {name}", 6, "export")
        exported(c, name)
    c.gone()


def library_part(n=400):
    """The Library with several hundred items: opened, scrolled, searched."""
    ws = workspace("library", [ADDS[0]], {k: SOURCES[k] for k in ("Background", "Logo")})
    d = os.path.join(W, "library-files")
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    os.makedirs(ws + "/recordings/thumbnails")
    items = []
    for i in range(n):
        f, t = f"{d}/Recording {i:03}.mp4", f"{ws}/recordings/thumbnails/{i:03}.jpg"
        subprocess.run(["cp", "-c", os.path.join(M, f"piece-{i % 6}.mp4"), f])
        subprocess.run(["cp", "-c", os.path.join(M, f"piece-{i % 6}.jpg"), t])
        items.append(dict(id=ident(f"item {i}"), kind=("recording", "clip", "export")[i % 3], title=f"Recording {i:03}", files=[dict(path=f)],
                          started_ms=1_790_000_000_000 + i * 3_600_000, duration_ms=4000, thumbnail=t))
    json.dump(dict(items=items), open(ws + "/recordings/index.json", "w"))
    c = Copy(ws, "home-library")
    c.ready()
    c.do("raise")
    time.sleep(6)
    mark, t = c.at(), time.time()
    c.do("library-newest none")
    time.sleep(3)
    keep("library", f"{n} items, opened", c.window(mark, time.time() - t))
    c.picture("library")
    keep("library", "at rest", c.measure(10))
    mark, t = c.at(), time.time()
    c.do("wheel 900,500 -60 120")
    time.sleep(3)
    keep("library", "scrolled", c.window(mark, time.time() - t))
    c.picture("library-scrolled")
    c.do("wheel 900,500 60 140")
    time.sleep(3)
    mark, t = c.at(), time.time()
    c.do("library-search 39")
    time.sleep(1.5)
    keep("library", "searched", c.window(mark, time.time() - t))
    c.picture("library-searched")
    c.gone()


def time_part(minutes=20):
    """Memory over time: scenes switched every 5 s; a raw recording for the first half (the
    Editor's long one), then recordings started and stopped every half minute; then rest."""
    rec = os.path.join(W, "rec-time")
    shutil.rmtree(rec, ignore_errors=True)
    os.makedirs(rec)
    shutil.rmtree(os.path.join(W, "home-time"), ignore_errors=True)
    ws = six(clips=False)
    dst = os.path.join(W, "time.lightair")
    shutil.rmtree(dst, ignore_errors=True)
    shutil.copytree(ws, dst)
    c = Copy(dst, "home-time")
    c.ready()
    c.do("soak-record-folder " + rec)
    c.do("raise")
    c.api("scene.switch", scene="Desktop")
    time.sleep(20)
    rows, t0 = [], time.time()

    def row(what):
        v = meter.Snapshot(c.pid)
        rows.append(dict(t=round(time.time() - t0), what=what, mb=round(sum(u[7] for u in v.use.values()) / 1e6), mb_main=round(v.use[c.pid][7] / 1e6),
                         threads=sum(meter.threads(p) for p in v.pids), procs=len(v.pids)))
        print("time     ", rows[-1], flush=True)

    row("start")
    order = ["Just Chatting", "Desktop", "BRB", "Gameplay", "Starting Soon", "Desktop", "Ending", "Gameplay"]
    k, half = 0, minutes * 30
    c.do("raw on")
    c.api("record.start")
    while time.time() - t0 < half:
        time.sleep(5)
        k += 1
        c.api("scene.switch", scene=order[k % len(order)])
        if k % 12 == 0:
            row("raw recording")
    c.api("record.stop")
    time.sleep(10)
    row("raw recording stopped")
    c.do("raw off")
    on = False
    while time.time() - t0 < minutes * 60:
        time.sleep(5)
        k += 1
        c.api("scene.switch", scene=order[k % len(order)])
        if k % 6 == 0:
            on = not on
            c.api("record.start" if on else "record.stop")
        if k % 12 == 0:
            row("recordings on and off")
    if on:
        c.api("record.stop")
    c.api("scene.switch", scene="Desktop")
    time.sleep(45)
    row("rest")
    s = c.api("stats.get")
    keep("time", "memory", dict(start_mb=rows[0]["mb"], end_mb=rows[-1]["mb"], start_main=rows[0]["mb_main"], end_main=rows[-1]["mb_main"], peak_mb=max(r["mb"] for r in rows),
                                threads=[rows[0]["threads"], rows[-1]["threads"]], late=s["lagged_frames"], frames=s["total_frames"], rows=rows))
    shutil.copy(c.logfile, os.path.join(W, "time.log"))
    c.gone()
    # the short recordings go; the raw one stays for the Editor
    for f in os.listdir(rec):
        if f.endswith(".mp4") and not any(f in open(os.path.join(d, "take.json")).read() for d, _, fs in os.walk(rec) if "take.json" in fs):
            os.remove(os.path.join(rec, f))


def size_part():
    du = lambda p: int(subprocess.run(["du", "-sk", p], capture_output=True, text=True).stdout.split()[0]) / 1024
    c = APP + "/Contents/"
    keep("size", "on disk (MB)", {"all": round(du(APP))} | {os.path.basename(p): round(du(c + p)) for p in os.listdir(c) if du(c + p) >= 1})


PARTS = dict(size=size_part, start=start_part, rest=rest_part, live=live_part, outputs=outputs_part, library=library_part, time=time_part, editor=editor_part, export=export_part)


def prepare():
    os.makedirs(M, exist_ok=True)
    os.makedirs(W, exist_ok=True)
    for n in ("appquit", "winup"):
        if not os.path.exists(os.path.join(B, n)):
            subprocess.run(["swiftc", "-O", os.path.join(TOOLS, n + ".swift"), "-o", os.path.join(B, n)], check=True)
    if not os.path.exists(os.path.join(M, "gameplay.mp4")):
        subprocess.run(["sh", os.path.join(TOOLS, "make_media.sh"), M], check=True)
    for p in ("alerts.html", "chat.html"):
        shutil.copy(os.path.join(TOOLS, p), M)
    ff = ["ffmpeg", "-v", "error", "-y"]
    for i in range(6):
        if not os.path.exists(os.path.join(M, f"piece-{i}.mp4")):
            subprocess.run(ff + ["-ss", str(i * 8), "-i", M + "/gameplay.mp4", "-t", "4", "-c:v", "h264_videotoolbox", "-b:v", "16M", "-g", "120", "-c:a", "aac", f"{M}/piece-{i}.mp4"], check=True)
            subprocess.run(ff + ["-i", f"{M}/piece-{i}.mp4", "-frames:v", "1", "-vf", "scale=480:-2", f"{M}/piece-{i}.jpg"], check=True)
    if not os.path.exists(M + "/face.mp4"):
        subprocess.run([sys.executable, os.path.join(TOOLS, "make_face.py"), M], check=True)
    for a, b in (("gameplay.mp4", "gameplay2.mp4"), ("face.mp4", "face2.mp4")):
        subprocess.run(["cp", "-c", f"{M}/{a}", f"{M}/{b}"], check=True)


def whole(tag, only=None):
    prepare()
    t = time.time()
    for name, part in PARTS.items():
        if only and name not in only:
            continue
        try:
            part()
        except Exception as e:
            import traceback
            traceback.print_exc()
            keep(name, "FAILED", {"error": repr(e)[:400]})
            if Copy.last and Copy.last.p.poll() is None:
                print(Copy.last.log()[-2500:])
                Copy.last.p.kill()
            time.sleep(3)
        out = os.path.join(B, f"whole-{tag}.json")
        old = json.load(open(out)) if os.path.exists(out) else {}
        json.dump(old | RESULTS, open(out, "w"), indent=1)
    print(f"{(time.time() - t) / 60:.1f} minutes, {STARTS['copies']} copies started", flush=True)
