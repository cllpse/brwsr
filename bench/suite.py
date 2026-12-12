#!/usr/bin/env python3
"""Benchmarks brwsr against Google Chrome, scenario by scenario.

usage: bench/suite.py [--rounds N] [--only CONFIG,...] [scenario...]
       (--only: these browsers, in this order, instead of brwsr and chrome)
       bench/suite.py --warmup [CONFIG...]
       bench/suite.py --report bench/out/suite-<time>.json

Scenarios: startup scroll webgl video audio tabs sites (by default, in that
           order), and speedometer and motionmark when named.

brwsr is Chromium (CEF) of the same version as Chrome, so Blink and V8 are the
same in both; the default scenarios measure what brwsr adds around them:
starting, presenting frames, tabs and pages at rest. Speedometer and MotionMark
mostly measure the engine, so they run only when named, and shortened (3
iterations; 8 s per test): their scores compare the two browsers but not other
published scores.

Built to be quick (~3 minutes): no warm-up and no idle waits, short
measurements while each browser works, one round (--rounds N for more).

Each browser runs alone, in a window filling an otherwise empty workspace
(WORKSPACE), and the browsers take turns, scenario by scenario, the order
alternating between scenarios and rounds. Power and GPU
figures are the whole machine's, so nothing else should be running. Writes
bench/out/suite-<time>.json, after every scenario.

The browsers:
  brwsr            the installed copy (~/.local/lib/brwsr), without
                   extensions (BRWSR_NO_EXTENSIONS); ad blocking on, as shipped
  brwsr-dev        the same, built from this tree: run.sh's bundle
                   (target/bundle-release), like brwsr otherwise
  brwsr-noadblock  the same with BRWSR_NO_ADBLOCK, for real sites
  brwsr-ext        with Proton Pass turned on, for real sites
  brwsr-floating, brwsr-dev-floating
                   brwsr and brwsr-dev with the toolbar displayed on top of
                   the page, at the bottom, always shown (the others have the
                   default settings: the toolbar above the page)
  chrome           Google Chrome with the user's chrome-flags.conf (native
                   Wayland), minus its --load-extension (Omarchy's bundled
                   extensions), and pages at 1.5 device pixels per CSS pixel
                   like brwsr's (--force-device-scale-factor=1.5)
Each has its own profile in bench/out/profiles, kept between runs; --warmup
fills them (caches, ad block lists, Proton Pass) before the first run.

Each browser runs in its own systemd scope, whose cgroup holds all its
processes. Measured:
  - CPU: the browser's (the cgroup's), and Hyprland's, which composites it;
    100% is one core
  - GPU: busy % (gpu_busy_percent: the whole GPU), and time on each engine
    (graphics, video decode) per DRM client from fdinfo: browser, Hyprland
  - power: the APU's package power (amdgpu PPT: CPU, GPU and memory)
  - memory: the cgroup's anon + shmem + kernel memory (not page cache) and
    its peak, and VRAM + GTT in use against before the browser started
  - in the page, through CDP: frame rates (requestAnimationFrame), video
    frames presented (requestVideoFrameCallback) and the decoder used,
    load times, benchmark scores
"""
import base64, glob, http.server, io, json, os, re, socket, statistics, struct, subprocess, sys, threading, time
import urllib.parse, urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import probe  # noqa: E402

OUT = probe.S
LOCAL = f"http://127.0.0.1:{probe.PORT}"
STATIC = f"{LOCAL}/probe.html?static"
CDP_PORT = 9222
WORKSPACE = "7"
BRWSR = os.path.expanduser("~/.local/lib/brwsr/brwsr")
BRWSR_DEV = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "target/bundle-release/brwsr")
PROFILES = f"{OUT}/profiles"
CARD = next(os.path.dirname(p) for p in glob.glob("/sys/class/drm/card*/device/gpu_busy_percent"))
HWMON = next(os.path.dirname(p) for p in glob.glob("/sys/class/hwmon/hwmon*/name") if probe.read(p).strip() == "amdgpu")
SITES = [
    "https://en.wikipedia.org/wiki/Web_browser",
    "https://github.com/torvalds/linux",
    "https://www.youtube.com/",
    "https://www.reddit.com/r/linux/",
    "https://www.bbc.com/news",
    "https://stackoverflow.com/questions/11227809/why-is-processing-a-sorted-array-faster-than-processing-an-unsorted-array",
    "https://www.theverge.com/",
    "https://www.amazon.com/",
    "https://www.nytimes.com/",
    "https://news.ycombinator.com/",
    "https://developer.mozilla.org/en-US/docs/Web/JavaScript",
    "https://www.theguardian.com/international",
    "https://edition.cnn.com/",
    "https://www.espn.com/",
    "https://www.imdb.com/chart/top/",
    "https://www.twitch.tv/directory",
    "https://www.apple.com/",
    "https://www.google.com/maps",
    "https://medium.com/",
    "https://www.ebay.com/",
]
# One clip: decoding is Chromium's, the same hardware decoder in both browsers;
# what brwsr adds is presenting the frames, which is the same for any codec.
# Also in out/media: vp9-1080p60.webm, av1-2160p60.webm.
VIDEOS = ["vp9-2160p60.webm"]


# The settings of the -floating configs: the toolbar on top of the page, at
# the bottom, always shown.
FLOATING = {"toolbar_at_bottom": True, "on_top": True, "show": "always"}
# brwsr-ext's: Proton Pass, which is off by default, turned on.
WITH_PASS = {"proton_pass": True}


def config(name):
    if name.startswith("brwsr"):
        # The profile is shared: its settings are the config's at each launch.
        settings = f"{PROFILES}/brwsr/data/brwsr/settings.json"
        os.makedirs(os.path.dirname(settings), exist_ok=True)
        saved = {**(FLOATING if name.endswith("-floating") else {}), **(WITH_PASS if name == "brwsr-ext" else {})}
        if saved:
            json.dump(saved, open(settings, "w"))
        elif os.path.exists(settings):
            os.remove(settings)
        env = {"XDG_DATA_HOME": f"{PROFILES}/brwsr/data", "XDG_CACHE_HOME": f"{PROFILES}/brwsr/cache",
               "BRWSR_CEF_SWITCHES": f"--remote-debugging-port={CDP_PORT}"}
        if name != "brwsr-ext":
            env["BRWSR_NO_EXTENSIONS"] = "1"
        if name == "brwsr-noadblock":
            env["BRWSR_NO_ADBLOCK"] = "1"
        return [BRWSR_DEV if name.startswith("brwsr-dev") else BRWSR], env
    flags = [l.strip() for l in open(os.path.expanduser("~/.config/chrome-flags.conf"))
             if l.strip() and not l.startswith("#") and not l.startswith("--load-extension")]
    return ["/opt/google/chrome/google-chrome", *flags, f"--user-data-dir={PROFILES}/chrome", "--no-first-run",
            "--no-default-browser-check", "--force-device-scale-factor=1.5",
            f"--remote-debugging-port={CDP_PORT}"], {}


# --- CDP: a minimal WebSocket client, enough for DevTools on localhost ---

class CDP:
    def __init__(self, url, timeout=30):
        u = urllib.parse.urlparse(url)
        self.sock = socket.create_connection((u.hostname, u.port), timeout=timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        self.sock.sendall((f"GET {u.path} HTTP/1.1\r\nHost: {u.hostname}:{u.port}\r\nUpgrade: websocket\r\n"
                           f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise ConnectionError("no handshake")
            buf += chunk
        head, self.buf = buf.split(b"\r\n\r\n", 1)
        if b" 101 " not in head.split(b"\r\n")[0]:
            raise ConnectionError(head.split(b"\r\n")[0].decode())
        self.next_id, self.results, self.events = 0, {}, []

    def _exact(self, n):
        while len(self.buf) < n:
            chunk = self.sock.recv(1 << 16)
            if not chunk:
                raise ConnectionError("closed")
            self.buf += chunk
        data, self.buf = self.buf[:n], self.buf[n:]
        return data

    def _send(self, op, payload):
        n = len(payload)
        head = bytes([0x80 | op]) + (bytes([0x80 | n]) if n < 126 else
                                     bytes([0x80 | 126]) + struct.pack(">H", n) if n < 65536 else
                                     bytes([0x80 | 127]) + struct.pack(">Q", n))
        mask = os.urandom(4)
        self.sock.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))

    def _message(self):
        parts = []
        while True:
            b0, b1 = self._exact(2)
            n = b1 & 0x7F
            n = struct.unpack(">H", self._exact(2))[0] if n == 126 else struct.unpack(">Q", self._exact(8))[0] if n == 127 else n
            data = self._exact(n)
            op = b0 & 0x0F
            if op == 9:
                self._send(10, data)
                continue
            if op == 8:
                raise ConnectionError("closed by the browser")
            parts.append(data)
            if b0 & 0x80:
                return json.loads(b"".join(parts))

    def send(self, method, params=None):
        self.next_id += 1
        self._send(1, json.dumps({"id": self.next_id, "method": method, "params": params or {}}).encode())
        return self.next_id

    def wait(self, id, timeout=30):
        end = time.monotonic() + timeout
        while id not in self.results:
            left = end - time.monotonic()
            if left <= 0:
                raise TimeoutError(f"no reply to {id}")
            self.sock.settimeout(left)
            msg = self._message()
            if "id" in msg:
                self.results[msg["id"]] = msg
            else:
                self.events.append(msg)
        msg = self.results.pop(id)
        if "error" in msg:
            raise RuntimeError(msg["error"])
        return msg["result"]

    def call(self, method, params=None, timeout=30):
        return self.wait(self.send(method, params), timeout)

    def start(self, expression, gesture=False):
        return self.send("Runtime.evaluate", {"expression": expression, "awaitPromise": True,
                                              "returnByValue": True, "userGesture": gesture})

    def result(self, id, timeout=30):
        r = self.wait(id, timeout)
        if "exceptionDetails" in r:
            raise RuntimeError(r["exceptionDetails"].get("exception", {}).get("description") or r["exceptionDetails"])
        return r["result"].get("value")

    def eval(self, expression, timeout=30, gesture=False):
        return self.result(self.start(expression, gesture), timeout)

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


LOADED = ("new Promise(r => document.readyState === 'complete' ? r() : addEventListener('load', () => r()))"
          ".then(() => performance.timeOrigin + performance.getEntriesByType('navigation')[0].loadEventEnd)")


# --- The test pages' server: byte ranges, so videos seek and loop ---

class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=probe.BENCH, **kwargs)

    def log_message(self, *args):
        pass

    def send_head(self):
        m = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
        path = self.translate_path(self.path)
        if not m or not os.path.isfile(path):
            return super().send_head()
        with open(path, "rb") as f:
            size = os.fstat(f.fileno()).st_size
            start, end = int(m.group(1)), min(int(m.group(2) or size - 1), size - 1)
            if start >= size:
                self.send_error(416)
                return None
            f.seek(start)
            body = f.read(end - start + 1)
        self.send_response(206)
        self.send_header("Content-Type", self.guess_type(path))
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        return io.BytesIO(body)


class Server(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def handle_error(self, request, client_address):
        pass  # browsers drop media requests midway


def serve():
    server = Server(("127.0.0.1", probe.PORT), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


# --- Browsers ---

OWN_CGROUP = "/sys/fs/cgroup" + open("/proc/self/cgroup").read().strip().split("::", 1)[1]


def hypr(*args):
    return subprocess.run(["hyprctl", *args], capture_output=True, text=True).stdout


def clients():
    return json.loads(hypr("clients", "-j") or "[]")


def park_cursor():
    """Moves the pointer off the page, so hover effects don't touch it: to the
    middle of the right edge, in the gap outside the window. Not a corner:
    every screen corner opens the window switcher (cllpse.window-switcher),
    which covers the browser and keeps it from finishing its page."""
    m = next(m for m in json.loads(hypr("monitors", "-j")) if m["focused"])
    w, h = round(m["width"] / m["scale"]), round(m["height"] / m["scale"])
    hypr("dispatch", f"hl.dsp.cursor.move({{ x = {m['x'] + w - 1}, y = {m['y'] + h // 2} }})")


class Browser:
    count = 0

    def __init__(self, name, urls):
        Browser.count += 1
        cmd, env = config(name)
        self.name = name
        self.unit = f"bench-{name}-{os.getpid()}-{Browser.count}"
        uid = os.getuid()
        self.cg = f"/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/{self.unit}.scope"
        self.gpu_base = gpu_memory()
        self.log = open(f"{OUT}/suite-{name}.log", "a")
        self.log.write(f"\n=== {time.strftime('%H:%M:%S')} {' '.join(urls)[:200]}\n")
        self.log.flush()
        self.t0 = time.time()
        self.proc = subprocess.Popen(["systemd-run", "--user", "--scope", "--quiet", f"--unit={self.unit}", *cmd, *urls],
                                     env=dict(os.environ, **env), stdout=self.log, stderr=self.log,
                                     start_new_session=True)
        self.pages = []
        self.groups = [self.cg]

    def cgroups(self):
        """The browser's cgroups: its scope, and the one Chrome moves itself
        into once started (app-com.google.Chrome-<pid>.scope, through systemd),
        which its later processes inherit.

        Never the suite's own cgroup: systemd-run starts in it and moves into
        the scope only a moment later, and a read in between would count the
        suite, and the terminal it runs in, as the browser, and close() would
        then stop them."""
        text = probe.read(f"/proc/{self.proc.pid}/cgroup")
        if text and "::" in text:
            path = "/sys/fs/cgroup" + text.strip().split("::", 1)[1]
            if path not in self.groups and path != OWN_CGROUP:
                self.groups.append(path)
        return self.groups

    def pids(self):
        return [int(p) for cg in self.cgroups() for p in (probe.read(f"{cg}/cgroup.procs") or "").split()]

    def cpu_usec(self):
        return sum(cg_value(cg, "cpu.stat", "usage_usec") for cg in self.cgroups())

    def window(self, timeout=40):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            pids = set(self.pids())
            for c in clients():
                if c["pid"] in pids:
                    self.t_window = time.time() - self.t0
                    self.address = c["address"]
                    # Straight to the browser: focus its window (which shows
                    # its workspace), then take the pointer back off the
                    # page, since focusing warps it to the window's middle.
                    hypr("dispatch", f'hl.dsp.focus({{ window = "address:{c["address"]}" }})')
                    park_cursor()
                    return c
            time.sleep(0.02)
        raise TimeoutError(f"{self.name}: no window")

    def targets(self):
        with urllib.request.urlopen(f"http://127.0.0.1:{CDP_PORT}/json", timeout=5) as r:
            return [t for t in json.load(r) if t["type"] == "page"]

    def page(self, match, timeout=60):
        """The tab whose URL has `match` in it, once its page has replaced
        the about:blank it starts with: the tab is listed under its URL
        before then, and about:blank counts as loaded already."""
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            try:
                for t in self.targets():
                    if match in t["url"]:
                        page = CDP(t["webSocketDebuggerUrl"])
                        self.pages.append(page)
                        while time.monotonic() < end:
                            try:
                                if page.eval("location.href", timeout=5) != "about:blank":
                                    return page
                            except RuntimeError:  # between documents
                                pass
                            time.sleep(0.05)
            except OSError:
                pass
            time.sleep(0.1)
        raise TimeoutError(f"{self.name}: no page matching {match}")

    def close(self):
        for page in self.pages:
            page.close()
        pids = set(self.pids())
        for c in clients():
            if c["pid"] in pids:
                hypr("dispatch", f'hl.dsp.window.close({{ window = "address:{c["address"]}" }})')
        end = time.monotonic() + 10
        while time.monotonic() < end and self.pids():
            time.sleep(0.1)
        if self.pids():
            for cg in self.cgroups():
                subprocess.run(["systemctl", "--user", "stop", os.path.basename(cg)], capture_output=True)
        try:
            self.proc.wait(10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        self.log.close()
        time.sleep(0.5)


# --- Measuring ---

def gpu_memory():
    return sum(int(probe.read(f"{CARD}/mem_info_{k}_used") or 0) for k in ("vram", "gtt"))


def cg_value(cg, name, key=None):
    text = probe.read(f"{cg}/{name}") or ""
    if key is None:
        return int(text.strip() or 0)
    m = re.search(rf"^{key} (\d+)", text, re.M)
    return int(m.group(1)) if m else 0


def ticks(pids):
    total = 0
    for p in pids:
        st = probe.read(f"/proc/{p}/stat")
        if st:
            rest = st[st.rindex(")") + 2:].split()
            total += int(rest[11]) + int(rest[12])
    return total


def engines(pids):
    out = {}
    for _, vals in probe.drm_clients(pids).items():
        for k, v in vals[1].items():
            if k.startswith("drm-engine-") and not k.startswith("drm-engine-capacity"):
                out[k[11:]] = out.get(k[11:], 0) + v
    return out


def measure(b, seconds):
    """CPU, GPU and power over the next `seconds`. `b` None: no browser."""
    hyprland = probe.by_comm("Hyprland")
    pids = b.pids() if b else []
    root = probe.Snapshot(b.proc.pid, {}) if b else None
    t, cpu, h, eng, heng = (time.monotonic(), b.cpu_usec() if b else 0,
                            ticks(hyprland), engines(pids), engines(hyprland))
    busy, power = [], []
    end = t + seconds
    while time.monotonic() < end:
        busy.append(int(probe.read(f"{CARD}/gpu_busy_percent") or 0))
        power.append(int(probe.read(f"{HWMON}/power1_average") or 0) / 1e6)
        time.sleep(0.1)
    pids = b.pids() if b else []
    dt = time.monotonic() - t
    cpu2 = b.cpu_usec() if b else 0
    eng2, heng2 = engines(pids), engines(hyprland)
    pct = lambda a, z: {k: (v - a.get(k, 0)) / 1e9 / dt * 100 for k, v in z.items() if v - a.get(k, 0) > 0}
    out = {
        "cpu": (cpu2 - cpu) / 1e6 / dt * 100,
        "hyprland_cpu": (ticks(hyprland) - h) * 100 / probe.HZ / dt,
        "gpu_busy": statistics.mean(busy),
        "power": statistics.mean(power),
        "engines": pct(eng, eng2),
        "hyprland_engines": pct(heng, heng2),
    }
    if root:
        report = probe.cpu_report(root, probe.Snapshot(b.proc.pid, {}))
        out["types"] = report["types"]
        out["type_engines"] = report["gpu"]
    return out


def memory(b):
    """Summed over the browser's cgroups; the peak is each one's peak, added."""
    stat = lambda k: sum(cg_value(cg, "memory.stat", k) for cg in b.cgroups())
    return {"ram": stat("anon") + stat("shmem") + stat("kernel"), "anon": stat("anon"), "shmem": stat("shmem"),
            "kernel": stat("kernel"), "peak": sum(cg_value(cg, "memory.peak") for cg in b.cgroups()),
            "gpu": gpu_memory() - b.gpu_base, "processes": len(b.pids())}


def viewport(page):
    return page.eval("({width: innerWidth, height: innerHeight, dpr: devicePixelRatio})")


def scroll_result(text):
    return {k: float(v.split("/")[0]) for k, v in re.findall(r"(\w+)=([\d./]+)", text)}


# --- Scenarios: each takes a browser config and returns one run's results ---

def startup(name):
    b = Browser(name, [STATIC + "&startup"])
    try:
        b.window()
        page = b.page("probe.html")
        loaded = page.eval(LOADED) / 1000 - b.t0
        view = viewport(page)
        return {"window": b.t_window, "loaded": loaded, "viewport": view, "memory": memory(b)}
    finally:
        b.close()


def scroll(name):
    b = Browser(name, [STATIC + "&scroll"])
    try:
        b.window()
        page = b.page("probe.html")
        page.eval(LOADED)
        before = memory(b)
        run = page.start("scrollFor(8)")
        time.sleep(1)
        m = measure(b, 6)
        return {"frames": scroll_result(page.result(run, 30)), "measure": m, "memory_before": before,
                "memory": memory(b)}
    finally:
        b.close()


def webgl(name):
    b = Browser(name, [f"{LOCAL}/webgl.html"])
    try:
        b.window()
        page = b.page("webgl.html")
        page.eval(LOADED)
        time.sleep(0.5)
        run = page.start("bench.run(8)")
        time.sleep(1)
        m = measure(b, 6)
        return {"frames": page.result(run, 30), "measure": m, "memory": memory(b)}
    finally:
        b.close()


def decoders(page):
    page.eval("1")  # takes in events sent so far
    props = {}
    for e in page.events:
        if e.get("method") == "Media.playerPropertiesChanged":
            for p in e["params"]["properties"]:
                props[p["name"]] = p["value"]
    return {k: props.get(k) for k in ("kVideoDecoderName", "kIsPlatformVideoDecoder", "kAudioDecoderName")}


def video(name):
    runs = {}
    for file in VIDEOS:
        b = Browser(name, [f"{LOCAL}/media.html?video=out/media/{file}"])
        try:
            b.window()
            page = b.page("media.html")
            page.eval(LOADED)
            page.call("Media.enable")
            page.eval("bench.play()")
            time.sleep(1.5)
            run = page.start("bench.frames(7)")
            time.sleep(0.5)
            m = measure(b, 6)
            runs[file] = {"frames": page.result(run, 30), "measure": m, "decoder": decoders(page),
                          "memory": memory(b)}
        finally:
            b.close()
    return runs


def audio(name):
    # Playing starts in the front tab, then a page the player opens takes the
    # front, leaving it playing behind. Chromium loads no media in a tab that
    # has never been shown, and CDP's Page.bringToFront doesn't switch
    # brwsr's tabs; window.open with a gesture opens a tab in front in both.
    b = Browser(name, [f"{LOCAL}/media.html?audio=out/media/audio.webm"])
    try:
        b.window()
        sound = b.page("media.html")
        sound.eval(LOADED)
        sound.call("Media.enable")
        sound.eval("bench.play()", gesture=True)
        sound.eval(f"window.open({json.dumps(STATIC + '&front')}), true", gesture=True)
        front = b.page("probe.html")
        front.eval(LOADED)
        time.sleep(1.5)
        before = sound.eval("bench.state()")
        m = measure(b, 6)
        after = sound.eval("bench.state()")
        return {"front": front.eval("document.visibilityState"), "before": before, "after": after,
                "decoder": decoders(sound), "measure": m, "memory": memory(b)}
    finally:
        b.close()


def wait_loaded(b, count, timeout):
    """Waits until `count` pages finished loading; returns the seconds it took and how many did."""
    end = time.monotonic() + timeout
    done = 0
    while time.monotonic() < end:
        done = 0
        try:
            for t in b.targets():
                page = CDP(t["webSocketDebuggerUrl"], timeout=5)
                try:
                    done += page.eval("document.readyState", timeout=5) == "complete"
                except (OSError, RuntimeError, TimeoutError, ConnectionError):
                    pass
                finally:
                    page.close()
        except OSError:
            pass
        if done >= count:
            break
        time.sleep(1)
    return time.time() - b.t0, done


def tabs(name):
    n = 40
    b = Browser(name, [f"{STATIC}&tab={i}" for i in range(n)])
    try:
        b.window()
        took, done = wait_loaded(b, n, 60)
        cpu_s = b.cpu_usec() / 1e6
        m = measure(b, 5)
        return {"tabs": n, "loaded": done, "load_time": took, "load_cpu_s": cpu_s, "measure": m, "memory": memory(b)}
    finally:
        b.close()


def sites(name):
    b = Browser(name, SITES)
    try:
        b.window()
        took, done = wait_loaded(b, len(SITES), 60)
        cpu_s = b.cpu_usec() / 1e6
        m = measure(b, 8)
        return {"tabs": len(SITES), "loaded": done, "load_time": took, "load_cpu_s": cpu_s, "measure": m,
                "memory": memory(b)}
    finally:
        b.close()


def speedometer(name):
    b = Browser(name, ["https://browserbench.org/Speedometer3.1/?startAutomatically=true&iterationCount=3"])
    try:
        b.window()
        page = b.page("Speedometer")
        end = time.monotonic() + 10 * 60
        while time.monotonic() < end:
            time.sleep(2)
            if page.eval("location.hash") == "#summary":
                break
        return {"score": page.eval("document.querySelector('#result-number').textContent"),
                "confidence": page.eval("document.querySelector('#confidence-number').textContent")}
    finally:
        b.close()


def motionmark(name):
    b = Browser(name, ["https://browserbench.org/MotionMark1.3.1/"])
    try:
        b.window()
        page = b.page("MotionMark")
        page.eval(LOADED)
        end = time.monotonic() + 30
        while time.monotonic() < end and page.eval("document.getElementById('start-button').disabled"):
            time.sleep(0.5)
        frame_rate = page.eval("document.getElementById('frame-rate-label').textContent")
        page.eval("benchmarkController.benchmarkDefaultParameters['test-interval'] = 8;"
                  " benchmarkController.startBenchmark(), true")
        end = time.monotonic() + 10 * 60
        result = None
        while time.monotonic() < end and not result:
            time.sleep(2)
            result = page.eval("document.querySelector('#results .score').textContent || null")
        details = page.eval("Array.from(document.querySelectorAll('#results-header tr')).map((r, i) => r.innerText.trim()"
                            " + ': ' + (document.querySelectorAll('#results-score tr')[i] || {}).innerText)")
        return {"score": result, "confidence": page.eval("document.querySelector('#results .confidence').textContent"),
                "details": details, "frame_rate": frame_rate}
    finally:
        b.close()


# Scenario: (function, browsers, runs of each: None for --rounds).
SCENARIOS = {
    "startup": (startup, ["brwsr", "chrome"], None),
    "scroll": (scroll, ["brwsr", "chrome"], None),
    "webgl": (webgl, ["brwsr", "chrome"], None),
    "video": (video, ["brwsr", "chrome"], None),
    "audio": (audio, ["brwsr", "chrome"], None),
    "tabs": (tabs, ["brwsr", "chrome"], None),
    "sites": (sites, ["brwsr", "chrome"], None),
    "speedometer": (speedometer, ["brwsr", "chrome"], None),
    "motionmark": (motionmark, ["brwsr", "chrome"], None),
}
# Engine benchmarks: run only when named (see the top of this file).
DEFAULT = [s for s in SCENARIOS if s not in ("speedometer", "motionmark")]


def warmup(names):
    for name in names or ("brwsr-ext", "chrome"):
        b = Browser(name, [STATIC] + SITES)
        try:
            b.window()
            wait_loaded(b, len(SITES) + 1, 150)
            time.sleep(30)
        finally:
            b.close()
        print(f"warmed up {name}", flush=True)


def main():
    argv = sys.argv[1:]
    if argv[:1] == ["--report"]:
        return report(json.load(open(argv[1])))
    rounds, only = 1, None
    if "--rounds" in argv:
        i = argv.index("--rounds"); rounds = int(argv[i + 1]); del argv[i:i + 2]
    if "--only" in argv:
        i = argv.index("--only"); only = argv[i + 1].split(","); del argv[i:i + 2]
    os.makedirs(OUT, exist_ok=True)
    server = serve()
    start_ws = json.loads(hypr("activeworkspace", "-j"))["name"]
    hypr("dispatch", f'hl.dsp.focus({{ workspace = "{WORKSPACE}" }})')
    park_cursor()
    time.sleep(1)
    try:
        if argv[:1] == ["--warmup"]:
            return warmup(argv[1:])
        path = f"{OUT}/suite-{time.strftime('%Y%m%d-%H%M')}.json"
        results = {"started": time.strftime("%Y-%m-%d %H:%M"), "runs": {}}
        for i, scenario in enumerate(argv or DEFAULT):
            fn, configs, n = SCENARIOS[scenario]
            configs = only or configs
            n = n or rounds
            runs = results["runs"].setdefault(scenario, {})
            for r in range(n):
                order = configs if (r + i) % 2 == 0 else configs[::-1]
                for name in order:
                    print(f"{time.strftime('%H:%M:%S')} {scenario} {name} (round {r + 1}/{n})", flush=True)
                    try:
                        runs.setdefault(name, []).append(fn(name))
                    except Exception as e:  # keep going; the error is a result too
                        runs.setdefault(name, []).append({"error": repr(e)})
                        print(f"  error: {e!r}", flush=True)
                    json.dump(results, open(path, "w"), indent=1)
        print(path)
        report(results)
    finally:
        hypr("dispatch", f'hl.dsp.focus({{ workspace = "{start_ws}" }})')
        server.shutdown()


def median(runs, path):
    """The median of the value at `path` (keys, "a.b.c") over the runs that have it."""
    vals = []
    for r in runs:
        for k in path.split("."):
            r = r.get(k) if isinstance(r, dict) else None
        if isinstance(r, (int, float)):
            vals.append(r)
    return statistics.median(vals) if vals else None


def report(results):
    """Prints each scenario as a table: one column per browser, medians over runs."""
    MB = 1 / (1 << 20)
    rows = {
        "startup": [("window s", "window", 1, 2), ("page loaded s", "loaded", 1, 2),
                    ("RAM MB", "memory.ram", MB, 0), ("peak MB", "memory.peak", MB, 0),
                    ("VRAM+GTT MB", "memory.gpu", MB, 0), ("processes", "memory.processes", 1, 0)],
        "frames": [("fps", "frames.fps", 1, 0), ("p95 ms", "frames.p95", 1, 1), ("p99 ms", "frames.p99", 1, 1),
                   ("jank", "frames.jank", 1, 0), ("CPU %", "measure.cpu", 1, 0), ("Hyprland CPU %", "measure.hyprland_cpu", 1, 0),
                   ("GPU busy %", "measure.gpu_busy", 1, 0), ("power W", "measure.power", 1, 1),
                   ("RAM MB", "memory.ram", MB, 0), ("VRAM+GTT MB", "memory.gpu", MB, 0)],
        "idle": [("loaded", "loaded", 1, 0), ("load s", "load_time", 1, 1), ("load CPU s", "load_cpu_s", 1, 1),
                 ("CPU % after", "measure.cpu", 1, 1),
                 ("Hyprland CPU %", "measure.hyprland_cpu", 1, 1), ("GPU busy %", "measure.gpu_busy", 1, 0),
                 ("power W", "measure.power", 1, 1), ("RAM MB", "memory.ram", MB, 0), ("peak MB", "memory.peak", MB, 0),
                 ("VRAM+GTT MB", "memory.gpu", MB, 0), ("processes", "memory.processes", 1, 0)],
        "audio": [("CPU %", "measure.cpu", 1, 1), ("Hyprland CPU %", "measure.hyprland_cpu", 1, 1),
                  ("GPU busy %", "measure.gpu_busy", 1, 0), ("power W", "measure.power", 1, 1), ("RAM MB", "memory.ram", MB, 0)],
    }
    kind = {"startup": "startup", "scroll": "frames", "webgl": "frames",
            "tabs": "idle", "sites": "idle", "audio": "audio"}

    def table(title, by_browser, metrics):
        names = list(by_browser)
        print(f"\n{title}")
        print(f"  {'':18}" + "".join(f"{n:>17}" for n in names))
        for label, path, scale, digits in metrics:
            cells = []
            for n in names:
                v = median(by_browser[n], path)
                cells.append("—" if v is None else f"{v * scale:.{digits}f}")
            print(f"  {label:18}" + "".join(f"{c:>17}" for c in cells))

    for scenario, by_browser in results["runs"].items():
        errors = {n: [r["error"] for r in runs if "error" in r] for n, runs in by_browser.items()}
        if any(errors.values()):
            print(f"\n{scenario} errors: {errors}")
        if scenario in kind:
            table(scenario, by_browser, rows[kind[scenario]])
        elif scenario == "video":
            files = sorted({f for runs in by_browser.values() for r in runs for f in r if f != "error"})
            for file in files:  # those the results have, which older ones have more of
                per = {n: [r[file] for r in runs if file in r] for n, runs in by_browser.items()}
                table(f"video {file}", per, rows["frames"][:1] + [
                    ("dropped", "frames.dropped", 1, 0), ("CPU %", "measure.cpu", 1, 0),
                    ("Hyprland CPU %", "measure.hyprland_cpu", 1, 0), ("GPU busy %", "measure.gpu_busy", 1, 0),
                    ("power W", "measure.power", 1, 1), ("RAM MB", "memory.ram", MB, 0)])
                for n, runs in per.items():
                    print(f"  {n} decoder: {[r.get('decoder') for r in runs]}")
        else:
            for n, runs in by_browser.items():
                for r in runs:
                    print(f"\n{scenario} {n}: " + json.dumps({k: v for k, v in r.items() if k != "details"}))
                    for line in r.get("details") or []:
                        print(f"    {line}")


if __name__ == "__main__":
    main()
