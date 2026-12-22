"""What an app costs, read from outside it (macOS): the kernel's own counts for its processes,
the GPU's time per process, the window server's and the media services' share."""
import ctypes, os, re, statistics, subprocess, time

LIBC = ctypes.CDLL("/usr/lib/libSystem.B.dylib")


class _Timebase(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


_tb = _Timebase()
LIBC.mach_timebase_info(ctypes.byref(_tb))
TICK_NS = _tb.numer / _tb.denom
SERVICES = ("WindowServer", "VTEncoderXPCService", "VTDecoderXPCService", "coreaudiod")


def rusage(pid):
    """proc_pid_rusage (RUSAGE_INFO_V6), the fields after the uuid; None when it isn't ours."""
    buf = (ctypes.c_uint64 * 80)()
    return list(buf[2:]) if LIBC.proc_pid_rusage(pid, 6, ctypes.byref(buf)) == 0 else None


def threads(pid):
    buf = (ctypes.c_uint8 * 96)()  # proc_taskinfo; pti_threadnum at 84
    n = LIBC.proc_pidinfo(pid, 4, ctypes.c_uint64(0), ctypes.byref(buf), 96)
    return int.from_bytes(bytes(buf[84:88]), "little") if n == 96 else 0


def seconds(t):
    days = 0
    if "-" in t:
        d, t = t.split("-")
        days = int(d)
    s = 0.0
    for p in t.split(":"):
        s = s * 60 + float(p)
    return days * 86400 + s


def processes():
    """{pid: (parent, cpu seconds, resident kB, command)} and {service: cpu seconds}."""
    out = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,time=,rss=,comm="], capture_output=True, text=True).stdout
    procs, services = {}, {}
    for line in out.splitlines():
        p = line.split(None, 4)
        if len(p) < 5:
            continue
        procs[int(p[0])] = (int(p[1]), seconds(p[2]), int(p[3]), p[4])
        name = os.path.basename(p[4].strip())
        if name in SERVICES:
            services[name] = services.get(name, 0.0) + seconds(p[2])
    return procs, services


def tree(pid, procs=None):
    procs = procs or processes()[0]
    out, todo = [], [pid]
    while todo:
        p = todo.pop()
        if p in procs:
            out.append(p)
            todo += [k for k, v in procs.items() if v[0] == p]
    return out


def gpu_ns():
    """GPU time used so far, per process (the graphics driver's own count)."""
    out = subprocess.run(["ioreg", "-r", "-c", "AGXDeviceUserClient", "-w", "0"], capture_output=True, text=True).stdout
    total = {}
    for block in out.split("+-o ")[1:]:
        m = re.search(r'"IOUserClientCreator" = "pid (\d+), ([^"]*)"', block)
        if m:
            who = "WindowServer" if m[2] == "WindowServer" else int(m[1])
            total[who] = total.get(who, 0) + sum(int(n) for n in re.findall(r'"accumulatedGPUTime"=(\d+)', block))
    return total


def gpu_busy():
    out = subprocess.run(["ioreg", "-r", "-d", "1", "-w", "0", "-c", "IOAccelerator"], capture_output=True, text=True).stdout
    m = re.search(r'"Device Utilization %"=(\d+)', out)
    return int(m[1]) if m else None


class Snapshot:
    def __init__(self, pid):
        procs, self.services = processes()
        self.pids = tree(pid, procs)
        self.use = {p: u for p in self.pids if (u := rusage(p))}
        self.gpu = gpu_ns()
        self.t = time.time()
        self.main = pid


def between(a, b):
    """What the app (and the system for it) did from one snapshot to the next, a second."""
    dt = b.t - a.t
    zero = [0] * 78

    def grew(i, pids=None):
        return sum(max(0, u[i] - a.use.get(p, zero)[i]) for p, u in b.use.items() if pids is None or p in pids)

    g = lambda p: max(0, b.gpu.get(p, 0) - a.gpu.get(p, 0)) / 1e6 / dt
    out = {
        "mw": grew(40) / dt / 1e6,
        "mw_main": grew(40, {b.main}) / dt / 1e6,
        "ginstr": grew(29) / dt / 1e9,
        "cpu": (grew(0) + grew(1)) * TICK_NS / 1e9 / dt * 100,
        "wakes": (grew(2) + grew(3)) / dt,
        "gpu_ms": sum(g(p) for p in b.pids),
        "disk_kb": grew(17) / dt / 1024,
        "server_cpu": (b.services.get("WindowServer", 0) - a.services.get("WindowServer", 0)) / dt * 100,
        "server_gpu_ms": g("WindowServer"),
        "media_cpu": sum(b.services.get(s, 0) - a.services.get(s, 0) for s in SERVICES[1:3]) / dt * 100,
        "mb": sum(u[7] for u in b.use.values()) / 1e6,
        "mb_main": b.use.get(b.main, zero)[7] / 1e6,
        "threads": sum(threads(p) for p in b.pids),
        "procs": len(b.pids),
    }
    return out


def measure(pid, secs, during=None):
    """The app over `secs`; `during(k)` runs each second."""
    a, busy = Snapshot(pid), []
    k = 0
    while time.time() - a.t < secs:
        time.sleep(min(1.0, max(0.05, secs - (time.time() - a.t))))
        busy.append(gpu_busy())
        if during:
            during(k)
        k += 1
    out = between(a, Snapshot(pid))
    out["gpu_busy"] = statistics.fmean([b for b in busy if b is not None] or [0])
    return out
