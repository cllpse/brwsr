#!/usr/bin/env python3
"""Summarize brwsr's performance logs (BRWSR_PERF_LOG=1, src/perf.rs).

usage: bench/perf.py [log.jsonl ...] [--host H] [--toolbar T] [--json]

With no file, reads the newest log in ~/.local/state/brwsr/perf (or under
$XDG_STATE_HOME). Several files are summarized together. --host keeps only
the seconds when that site was in front; --toolbar only those with the
toolbar placed so (as in the context). --json prints the summary as JSON.

The report splits the time by what the browser was doing, from each
sample's input and context: scrolling, other input, loading, playing sound,
animating (frames without input), and idle (none of these). The costs that
matter differ by state, and an average over all of it hides them. A table
by the toolbar's place compares its places (src/settings.rs) over the time
that wasn't idle.

A log is JSON lines. Events: `start` (version, CEF, environment, and
process_age_ms: how long the process had run when the log started),
`first_draw`, `first_frame`, `load` (tab, host, ms from the tab's loading
state turning on to off), `stall` (in: queue, inbox, flush or render; ms:
a stretch of GPUI's thread that long), `toolbar` (place: the toolbar's
place as the window first drew it so, as in the context), `end`.

A `sample` covers `dt` seconds (1, or 10 while idle). CPU is in % of one
core everywhere.
  context     tabs, how many load or play sound, the tab in front (host,
              frame rate given to Chromium, loading, audible, window_hidden),
              the display's refresh rate, the toolbar's place (toolbar: top
              or below, spanning the window; displayed on top of the page,
              top-over, top-hide or top-small at the top, over, hide or
              small at the bottom; up to 0.12 also tell and dodge, at the
              bottom) and whether it was out of its usual place there
              (toolbar_away: hidden, risen or small)
  input       events by kind: scroll, key (presses), click (presses), move,
              other (releases)
  frames      painted: frames Chromium painted, all tabs; superseded: of
              those, replaced by a newer one before GPUI's thread took them;
              full: painted with the whole page changed (or unknown);
              changed: the mean share of the page a frame changed;
              imported: buffers imported anew (Chromium's pool changed);
              committed: frames handed to the page's subsurface; gpui:
              frames GPUI drew itself (the page covered, or no subsurface);
              presented / discarded: the compositor's feedback, shown or
              dropped for a newer frame; zero_copy: shown without
              compositing (direct scanout); scroll_intervals: frames shown
              within 200 ms of a scroll input, by refreshes since the
              previous one: 1, 2, 3, 4 to 8; by_tab: paints per tab
  rate        frame rate changes (frame_rate.rs) and realignments (vsync.rs)
  latency_ms  histograms (counts over the start line's latency_buckets_ms,
              with n, mean, p50, p95, max): queue (paint to GPUI's thread
              taking it), paint_to_commit, commit_to_present, and
              scroll/key/click_to_present (input handled to the first frame
              committed after it on screen, if within 1 s)
  main        GPUI's thread: cpu, and its parts by wall time: inbox
              (applying CEF's changes; includes import and commit), flush
              (views reacting), render (building elements); draws: window
              frames drawn
  processes   by kind (main, gpu, renderer, utility:*, zygote): n, cpu,
              rss_mb (anonymous and shared memory), gpu (busy % per engine,
              from DRM fdinfo), vram_mb and gtt_mb (resident; a buffer shared
              between processes counts in each)
  threads     the main process's threads over 0.5%, by name, over the last
              `seconds` (read every 5 s, so only in some samples)
  compositor  Hyprland's cpu and gpu engines
  system      the whole machine's cpu, the GPU's busy % (amdgpu, read once
              a sample) and the APU's power in W (firmware average)
"""
import collections, glob, json, os, sys

STATES = ("scrolling", "input", "loading", "playing", "animating", "idle")


def logs_dir():
    state = os.environ.get("XDG_STATE_HOME") or os.path.expanduser("~/.local/state")
    return os.path.join(state, "brwsr", "perf")


def load(paths):
    lines = []
    for path in paths:
        with open(path) as f:
            for line in f:
                line = line.strip()
                if line:
                    try:
                        lines.append(json.loads(line))
                    except json.JSONDecodeError:
                        pass  # a line cut short by a crash
    return lines


def state(sample):
    input = sample.get("input", {})
    context = sample.get("context", {})
    front = context.get("front") or {}
    if input.get("scroll"):
        return "scrolling"
    if any(input.get(k) for k in ("key", "click", "move")):
        return "input"
    if context.get("loading"):
        return "loading"
    if front.get("audible"):
        return "playing"
    if sample["frames"]["painted"]:
        return "animating"
    return "idle"


class Histogram:
    def __init__(self, edges):
        self.edges = edges
        self.counts = [0] * (len(edges) + 1)
        self.max = 0.0
        self.sum = 0.0

    def add(self, h):
        for i, n in enumerate(h["h"]):
            self.counts[i] += n
        self.max = max(self.max, h["max"])
        self.sum += h["mean"] * h["n"]

    @property
    def n(self):
        return sum(self.counts)

    def percentile(self, share):
        rank = max(1, -(-share * self.n // 1))
        seen = 0
        for i, n in enumerate(self.counts):
            seen += n
            if seen >= rank:
                return min(self.edges[i], self.max) if i < len(self.edges) else self.max
        return self.max

    def summary(self):
        n = self.n
        if not n:
            return None
        return {"n": n, "mean": self.sum / n, "p50": self.percentile(0.5), "p95": self.percentile(0.95),
                "p99": self.percentile(0.99), "max": self.max}


def mean(pairs):
    """Time-weighted mean of (value, seconds) pairs, skipping missing values."""
    pairs = [(v, w) for v, w in pairs if v is not None]
    total = sum(w for _, w in pairs)
    return sum(v * w for v, w in pairs) / total if total else None


def browser_cpu(sample):
    return sum(p["cpu"] for p in sample["processes"].values())


def summarize(lines, host=None, toolbar=None):
    starts = [l for l in lines if l["type"] == "start"]
    edges = starts[0]["latency_buckets_ms"] if starts else []
    samples = [l for l in lines if l["type"] == "sample"]
    if host:
        samples = [s for s in samples if ((s["context"].get("front") or {}).get("host")) == host]
    if toolbar:
        samples = [s for s in samples if s["context"].get("toolbar") == toolbar]
    events = [l for l in lines if l["type"] not in ("sample",)]
    out = {"logs": len(starts), "versions": sorted({s.get("version") for s in starts}),
           "seconds": sum(s["dt"] for s in samples), "samples": len(samples)}
    out["startup"] = {}
    for kind in ("first_draw", "first_frame"):
        times = [(e["t"], s) for e in events if e["type"] == kind for s in starts[:1]]
        if starts:
            firsts = [e["t"] * 1000 + (starts[0].get("process_age_ms") or 0) for e in events if e["type"] == kind]
            if firsts:
                out["startup"][kind + "_ms"] = firsts[0]

    by_state = collections.defaultdict(list)
    for s in samples:
        by_state[state(s)].append(s)
    states = {}
    for name in STATES:
        group = by_state.get(name, [])
        if not group:
            continue
        secs = sum(s["dt"] for s in group)
        w = lambda f: mean((f(s), s["dt"]) for s in group)
        states[name] = {
            "seconds": secs,
            "browser_cpu": w(browser_cpu),
            "main_thread_cpu": w(lambda s: s["main"]["cpu"]),
            "hyprland_cpu": w(lambda s: (s.get("compositor") or {}).get("cpu")),
            "browser_gpu": w(lambda s: sum(sum(p["gpu"].values()) for p in s["processes"].values())),
            "hyprland_gpu": w(lambda s: sum(((s.get("compositor") or {}).get("gpu") or {}).values())),
            "gpu_busy": w(lambda s: s["system"].get("gpu_busy")),
            "power_w": w(lambda s: s["system"].get("power_w")),
            "painted_per_s": sum(s["frames"]["painted"] for s in group) / secs,
            "presented_per_s": sum(s["frames"]["presented"] for s in group) / secs,
            "draws_per_s": sum(s["main"]["draws"] for s in group) / secs,
        }
    out["states"] = states

    # By the toolbar's place: the time that wasn't idle, where they differ.
    by_toolbar = collections.defaultdict(list)
    for s in samples:
        if s["context"].get("toolbar"):
            by_toolbar[s["context"]["toolbar"]].append(s)
    toolbars = {}
    for place, group in sorted(by_toolbar.items(), key=lambda kv: -sum(s["dt"] for s in kv[1])):
        busy = [s for s in group if state(s) != "idle"]
        secs, busy_secs = sum(s["dt"] for s in group), sum(s["dt"] for s in busy)
        w = lambda f: mean((f(s), s["dt"]) for s in busy)
        frames = lambda key: sum(s["frames"][key] for s in busy)
        shown = frames("gpui") + frames("committed")
        toolbars[place] = {
            "seconds": secs,
            "active_seconds": busy_secs,
            "away_pct": 100 * sum(s["dt"] for s in group if s["context"].get("toolbar_away")) / secs,
            "browser_cpu": w(browser_cpu),
            "gpu_busy": w(lambda s: s["system"].get("gpu_busy")),
            "power_w": w(lambda s: s["system"].get("power_w")),
            "draws_per_s": sum(s["main"]["draws"] for s in busy) / busy_secs if busy_secs else None,
            "gpui_pct": 100 * frames("gpui") / shown if shown else None,
        }
    out["toolbars"] = toolbars

    active = [s for s in samples if state(s) != "idle"]
    total = lambda key: sum(s["frames"][key] for s in samples)
    painted, presented = total("painted"), total("presented")
    intervals = [sum(s["frames"]["scroll_intervals"][i] for s in samples) for i in range(4)]
    out["frames"] = {
        "painted": painted,
        "superseded_pct": 100 * total("superseded") / painted if painted else None,
        "full_pct": 100 * total("full") / painted if painted else None,
        "changed_share": (sum(s["frames"]["changed"] * s["frames"]["painted"] for s in samples) / painted
                          if painted else None),
        "imported": total("imported"),
        "committed": total("committed"),
        "gpui": total("gpui"),
        "presented": presented,
        "discarded_pct": 100 * total("discarded") / (presented + total("discarded")) if presented else None,
        "zero_copy_pct": 100 * total("zero_copy") / presented if presented else None,
        "scroll_intervals": intervals,
        "scroll_smooth_pct": 100 * intervals[0] / sum(intervals) if sum(intervals) else None,
    }
    hist = collections.defaultdict(lambda: Histogram(edges))
    for s in samples:
        for name, h in s.get("latency_ms", {}).items():
            hist[name].add(h)
    out["latency_ms"] = {name: h.summary() for name, h in hist.items()}

    def main_parts(group):
        w = lambda f: mean((f(s), s["dt"]) for s in group)
        parts = {k: w(lambda s, k=k: s["main"][k]) for k in ("cpu", "inbox", "import", "commit", "flush", "render")}
        if parts["cpu"] is not None:
            parts["other"] = parts["cpu"] - parts["inbox"] - parts["flush"] - parts["render"]
        return parts
    out["main_thread"] = {"active": main_parts(active) if active else None,
                          "idle": main_parts(by_state["idle"]) if by_state.get("idle") else None}

    def processes(group):
        kinds = sorted({k for s in group for k in s["processes"]})
        result = {}
        for k in kinds:
            present = [(s["processes"][k], s["dt"]) for s in group if k in s["processes"]]
            engines = sorted({e for p, _ in present for e in p["gpu"]})
            result[k] = {
                "n": max(p["n"] for p, _ in present),
                "cpu": mean((p["cpu"], dt) for p, dt in present),
                "cpu_max": max(p["cpu"] for p, _ in present),
                "rss_mb": mean((p["rss_mb"], dt) for p, dt in present),
                "rss_mb_max": max(p["rss_mb"] for p, _ in present),
                "gpu": {e: mean((p["gpu"].get(e, 0), dt) for p, dt in present) for e in engines},
                "vram_mb_max": max(p["vram_mb"] for p, _ in present),
                "gtt_mb_max": max(p["gtt_mb"] for p, _ in present),
            }
        return result
    out["processes"] = {"active": processes(active) if active else None,
                        "idle": processes(by_state["idle"]) if by_state.get("idle") else None}

    threads = collections.defaultdict(float)
    thread_secs = 0.0
    for s in samples:
        t = s.get("threads")
        if t:
            thread_secs += t["seconds"]
            for name, cpu in t["cpu"].items():
                threads[name] += cpu * t["seconds"]
    out["threads"] = dict(sorted(((n, v / thread_secs) for n, v in threads.items()), key=lambda x: -x[1])[:15]) \
        if thread_secs else {}

    sites = collections.defaultdict(list)
    for s in samples:
        sites[((s["context"].get("front") or {}).get("host")) or "-"].append(s)
    out["sites"] = {}
    for name, group in sorted(sites.items(), key=lambda kv: -sum(s["dt"] for s in kv[1])):
        secs = sum(s["dt"] for s in group)
        scroll = Histogram(edges)
        for s in group:
            if "scroll_to_present" in s.get("latency_ms", {}):
                scroll.add(s["latency_ms"]["scroll_to_present"])
        out["sites"][name] = {
            "seconds": secs,
            "active_seconds": sum(s["dt"] for s in group if state(s) != "idle"),
            "browser_cpu": mean((browser_cpu(s), s["dt"]) for s in group),
            "power_w": mean((s["system"].get("power_w"), s["dt"]) for s in group),
            "painted_per_s": sum(s["frames"]["painted"] for s in group) / secs,
            "scroll_to_present_p95": scroll.percentile(0.95) if scroll.n else None,
        }

    loads = collections.defaultdict(list)
    for e in events:
        if e["type"] == "load" and (not host or e.get("host") == host):
            loads[e.get("host") or "-"].append(e["ms"])
    out["loads"] = {h: {"n": len(v), "median_ms": sorted(v)[len(v) // 2], "max_ms": max(v)}
                    for h, v in sorted(loads.items(), key=lambda kv: -len(kv[1]))}

    stalls = [e for e in events if e["type"] == "stall"]
    out["stalls"] = {
        "count": dict(collections.Counter(e["in"] for e in stalls)),
        "longest": sorted(stalls, key=lambda e: -e["ms"])[:10],
    }

    fronted = [(s["context"]["front"], s["dt"]) for s in samples if s["context"].get("front")]
    # The display's rate is known once a frame has been shown.
    hz = [s["context"].get("refresh_hz") for s in samples if s["context"].get("refresh_hz")]
    full = max(hz) if hz else None
    out["rate"] = {
        "low_rate_pct": (100 * sum(dt for f, dt in fronted if full and f["rate"] < full - 1) /
                         sum(dt for _, dt in fronted)) if fronted and full else None,
        "changes_per_min": 60 * sum(s["rate"]["changes"] for s in samples) / out["seconds"] if samples else None,
        "realigns_per_min": 60 * sum(s["rate"]["realigns"] for s in samples) / out["seconds"] if samples else None,
        "refresh_hz": full,
    }
    return out


def fmt(v, places=1):
    if v is None:
        return "-"
    if isinstance(v, float):
        return f"{v:.{places}f}"
    return str(v)


def table(rows, header):
    widths = [max(len(str(r[i])) for r in rows + [header]) for i in range(len(header))]
    line = lambda r: "  ".join(str(c).rjust(w) if i else str(c).ljust(w) for i, (c, w) in enumerate(zip(r, widths)))
    print(line(header))
    for r in rows:
        print(line(r))


def report(o):
    print(f"{o['logs']} log(s), brwsr {', '.join(map(str, o['versions']))}: "
          f"{o['seconds'] / 60:.1f} min in {o['samples']} samples")
    if o["startup"]:
        print("startup: " + ", ".join(f"{k[:-3].replace('_', ' ')} {v:.0f} ms after launch"
                                       for k, v in o["startup"].items()))
    print("\nBy state (CPU in % of one core, GPU busy %, power W)")
    rows = [[n, fmt(s["seconds"], 0), fmt(s["browser_cpu"]), fmt(s["main_thread_cpu"]), fmt(s["hyprland_cpu"]),
             fmt(s["browser_gpu"]), fmt(s["hyprland_gpu"]), fmt(s["gpu_busy"], 0), fmt(s["power_w"]),
             fmt(s["painted_per_s"], 0), fmt(s["presented_per_s"], 0), fmt(s["draws_per_s"], 0)]
            for n, s in o["states"].items()]
    table(rows, ["state", "s", "cpu", "gpui thr", "hypr cpu", "gpu", "hypr gpu", "busy", "W",
                 "painted/s", "shown/s", "draws/s"])

    if o.get("toolbars"):
        print("\nBy toolbar (time not idle: CPU in % of one core, GPU busy %, power W; "
              "away: hidden, risen or small; gpui: page frames GPUI drew)")
        rows = [[p, fmt(t["seconds"], 0), fmt(t["active_seconds"], 0), fmt(t["away_pct"], 0),
                 fmt(t["browser_cpu"]), fmt(t["gpu_busy"], 0), fmt(t["power_w"]), fmt(t["draws_per_s"], 0),
                 fmt(t["gpui_pct"])]
                for p, t in o["toolbars"].items()]
        table(rows, ["toolbar", "s", "active s", "away %", "cpu", "busy", "W", "draws/s", "gpui %"])

    f = o["frames"]
    print(f"\nFrames: {f['painted']} painted ({fmt(f['superseded_pct'])}% superseded before GPUI took them, "
          f"{fmt(f['full_pct'])}% whole-page, {fmt(f['changed_share'] and 100 * f['changed_share'])}% of the page "
          f"changed on average), {f['imported']} buffers imported")
    print(f"  {f['committed']} to the subsurface, {f['gpui']} drawn by GPUI; {f['presented']} shown, "
          f"{fmt(f['discarded_pct'])}% dropped by the compositor, {fmt(f['zero_copy_pct'])}% scanned out directly")
    if sum(f["scroll_intervals"]):
        i = f["scroll_intervals"]
        print(f"  scrolling: {fmt(f['scroll_smooth_pct'])}% of frames one refresh apart "
              f"(1: {i[0]}, 2: {i[1]}, 3: {i[2]}, 4-8: {i[3]})")

    if o["latency_ms"]:
        print("\nLatency (ms; percentiles are bucket edges)")
        order = ["queue", "paint_to_commit", "commit_to_present", "scroll_to_present", "key_to_present",
                 "click_to_present"]
        rows = [[n, h["n"], fmt(h["mean"], 2), fmt(h["p50"], 2), fmt(h["p95"], 2), fmt(h["p99"], 2),
                 fmt(h["max"], 2)] for n in order if (h := o["latency_ms"].get(n))]
        table(rows, ["", "n", "mean", "p50", "p95", "p99", "max"])

    for when in ("active", "idle"):
        m = o["main_thread"][when]
        if m:
            print(f"\nGPUI's thread, {when}: {fmt(m['cpu'])}% = inbox {fmt(m['inbox'], 2)} "
                  f"(import {fmt(m['import'], 2)}, commit {fmt(m['commit'], 2)}) + flush {fmt(m['flush'], 2)} "
                  f"+ render {fmt(m['render'], 2)} + other (GPUI's layout, paint, present) {fmt(m.get('other'), 2)}")

    for when in ("active", "idle"):
        p = o["processes"][when]
        if not p:
            continue
        print(f"\nProcesses, {when}")
        rows = [[k, v["n"], fmt(v["cpu"]), fmt(v["cpu_max"]), fmt(v["rss_mb"], 0), fmt(v["rss_mb_max"], 0),
                 " ".join(f"{e} {fmt(b)}" for e, b in v["gpu"].items()) or "-", fmt(v["vram_mb_max"], 0),
                 fmt(v["gtt_mb_max"], 0)]
                for k, v in sorted(p.items(), key=lambda kv: -(kv[1]["cpu"] or 0))]
        table(rows, ["kind", "n", "cpu", "max", "rss MB", "max", "gpu %", "vram max", "gtt max"])

    if o["threads"]:
        print("\nMain process threads (% of one core, whole log): " +
              ", ".join(f"{n} {v:.1f}" for n, v in o["threads"].items()))

    if o["sites"]:
        print("\nSites in front")
        rows = [[h, fmt(s["seconds"], 0), fmt(s["active_seconds"], 0), fmt(s["browser_cpu"]), fmt(s["power_w"]),
                 fmt(s["painted_per_s"], 0), fmt(s["scroll_to_present_p95"], 1)]
                for h, s in list(o["sites"].items())[:15]]
        table(rows, ["host", "s", "active s", "cpu", "W", "painted/s", "scroll p95 ms"])

    if o["loads"]:
        print("\nPage loads")
        rows = [[h, v["n"], fmt(float(v["median_ms"]), 0), fmt(float(v["max_ms"]), 0)]
                for h, v in list(o["loads"].items())[:15]]
        table(rows, ["host", "n", "median ms", "max ms"])

    st = o["stalls"]
    if st["count"]:
        print("\nStalls (50 ms or more on GPUI's thread): " +
              ", ".join(f"{k} {v}" for k, v in st["count"].items()))
        for e in st["longest"]:
            print(f"  {e['ms']:.0f} ms in {e['in']} at {e['t']:.1f} s")

    r = o["rate"]
    low = (f"the tab in front below the display's {r['refresh_hz']:.0f} Hz {fmt(r['low_rate_pct'])}% of the time"
           if r["refresh_hz"] else "the display's rate unknown (no frame shown)")
    print(f"\nFrame rate: {low}; {fmt(r['changes_per_min'])} rate changes and "
          f"{fmt(r['realigns_per_min'])} realignments a minute")


def main():
    args = sys.argv[1:]
    as_json = "--json" in args
    host = toolbar = None
    if "--host" in args:
        i = args.index("--host")
        host = args[i + 1]
        del args[i:i + 2]
    if "--toolbar" in args:
        i = args.index("--toolbar")
        toolbar = args[i + 1]
        del args[i:i + 2]
    paths = [a for a in args if not a.startswith("--")]
    if not paths:
        found = sorted(glob.glob(os.path.join(logs_dir(), "*.jsonl")), key=os.path.getmtime)
        if not found:
            sys.exit(f"no logs in {logs_dir()}; run brwsr with BRWSR_PERF_LOG=1")
        paths = found[-1:]
    summary = summarize(load(paths), host, toolbar)
    if as_json:
        print(json.dumps(summary, indent=1))
    else:
        print(", ".join(paths))
        report(summary)


if __name__ == "__main__":
    main()
