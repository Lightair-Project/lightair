"""Which threads of a running app wake up, and how often (a System Trace of a few seconds):
  python3 tools/bench/wakes.py PID [seconds]"""
import collections, os, re, subprocess, sys, tempfile
import xml.etree.ElementTree as ET


def wakes(pid, secs=3):
    d = tempfile.mkdtemp()
    t = os.path.join(d, "t.trace")
    subprocess.run(["xctrace", "record", "--template", "System Trace", "--attach", str(pid), "--time-limit", f"{secs}s", "--output", t], capture_output=True)
    x = os.path.join(d, "t.xml")
    subprocess.run(["xctrace", "export", "--input", t, "--xpath", '/trace-toc/run/data/table[@schema="thread-state"]', "--output", x], capture_output=True)
    out = read(x, pid, secs)
    subprocess.run(["rm", "-rf", d])
    return out


def read(x, pid, secs):
    refs, count, ran = {}, collections.Counter(), collections.Counter()
    for row in ET.parse(x).getroot().iter("row"):
        cells = {}
        for e in row.iter():
            if "id" in e.attrib:
                refs[e.attrib["id"]] = e
        for e in row:
            e = refs.get(e.attrib.get("ref"), e)
            cells[e.tag] = e
        th, st, du = cells.get("thread"), cells.get("thread-state"), cells.get("duration")
        if th is None or st is None:
            continue
        name = th.attrib.get("fmt", "")
        if f"pid: {pid}" in name and (st.attrib.get("fmt") or st.text) == "Running":
            k = re.sub(r" \(.*", "", name).strip() or name
            count[k] += 1
            ran[k] += int(du.text or 0) if du is not None else 0
    return [(n / secs, ran[k] / 1e6 / secs, k) for k, n in count.most_common()]


if __name__ == "__main__":
    for n, ms, name in wakes(int(sys.argv[1]), int(sys.argv[2]) if len(sys.argv) > 2 else 3)[:40]:
        print(f"{n:8.1f} runs/s {ms:7.2f} ms/s  {name}")
