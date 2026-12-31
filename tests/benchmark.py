"""Measure desktop performance or session recovery in a disposable profile.

Run on an idle desktop. Reserve --move and --xvfb-input for disposable
displays. Windows resource counters require psutil.
"""
import argparse
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time
import uuid

from resident import connection, environment, invoke, service
from title_peer import serve_title


def resources(pid):
    """Sample the service alone, excluding the bridge and the test runner."""
    if os.name == "nt":
        import psutil
        p = psutil.Process(pid)
        with p.oneshot():
            t = p.cpu_times()
            cpu = t.user + t.system
            memory = p.memory_info()
            rss, peak = memory.rss, memory.peak_wset
            threads, handles = p.num_threads(), p.num_handles()
    else:
        proc = Path("/proc") / str(pid)
        # comm may contain spaces, so start at the state field after ')'.
        stat = (proc / "stat").read_text().rsplit(")", 1)[1].split()
        cpu = (int(stat[11]) + int(stat[12])) / os.sysconf("SC_CLK_TCK")
        rss = int(stat[21]) * os.sysconf("SC_PAGE_SIZE")
        status = (proc / "status").read_text().splitlines()
        peak = int(next(s for s in status if s.startswith("VmHWM:")).split()[1]) * 1024
        threads, handles = int(stat[17]), len(list((proc / "fd").iterdir()))
    return dict(cpu_ms=round(cpu * 1000, 3), rss_mib=round(rss / 2**20, 2),
                peak_rss_mib=round(peak / 2**20, 2), threads=threads, handles_or_fds=handles)


def log(**fields):
    print(json.dumps(fields), flush=True)


def observe_idle(pid, seconds, *, connected):
    # A live cursor follows pointer events and listens for stop keys.
    # Distinguish an idle bridge from an idle Windows input session. Read
    # only the event timestamp at the two endpoints, never the keys.
    def last_input():
        import ctypes as c
        info = (c.c_uint32 * 2)(8, 0)
        if not c.windll.user32.GetLastInputInfo(c.byref(info)):
            raise c.WinError()
        return info[1]

    fields = {"connected_idle_seconds" if connected else "idle_seconds": seconds}
    if os.name == "nt":
        last = last_input()
    before = resources(pid)
    time.sleep(seconds)
    after = resources(pid)
    if os.name == "nt":
        fields["input_changed"] = last_input() != last
    log(**fields, idle_cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3),
        idle_start=before, idle_end=after)


class ResumePeer(BaseHTTPRequestHandler):
    """Stop the clock when the first prompt arrives, before any inference."""

    def log_message(self, *args):
        pass

    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        elapsed = (time.perf_counter_ns() - self.server.started) / 1e6
        peak = resources(self.server.pid)["peak_rss_mib"]
        # The two journals should present the same live task. An accidental
        # summary request or replay of archived events invalidates the sample.
        assert b"old-operation-" not in data and b"data:image" not in data
        assert all(data.count(tag) == 1 for tag in
                   (b"pinned-indicator", b"fresh-indicator", b"summary-indicator"))
        call = dict(type="function", id="test", function=dict(
            name="handoff", arguments=json.dumps(dict(completed=True, text="ok"))))
        answer = {"choices": [{"finish_reason": "tool_calls", "message": {"tool_calls": [call]}}]}
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(answer).encode())
        self.server.sample = elapsed, peak


def benchmark_resume(binary, samples):
    """Time a new exec process against a synthetic, already compacted task."""
    with tempfile.TemporaryDirectory(prefix="cyberhand-resume-") as home, \
            HTTPServer(("127.0.0.1", 0), ResumePeer) as server:
        root = Path(home)
        (root / "sessions").mkdir()
        env = environment(home)
        server.timeout = 10
        provider = dict(base_url=f"http://127.0.0.1:{server.server_port}/v1",
                        models=[dict(id="test", input=["text", "image"])])
        (root / "models.json").write_text(json.dumps({"providers": {"local": provider}}))
        (root / "config.json").write_text('{"exec":{"model":"local/test","vision":"on-demand"}}')
        for count in (100, 100_000):
            sid = str(uuid.uuid4())
            path = root / "sessions" / (sid + ".jsonl")
            # Generate the archive outside the timed region. Each subsequent
            # run appends a short, verified handoff to this same task.
            with path.open("wb") as file:
                def line(record):
                    file.write(json.dumps(record, separators=(",", ":")).encode() + b"\n")

                def event(role, text, **extra):
                    line(dict(id=file.tell(), timestamp_ms=1100000000000, role=role, text=text, **extra))

                line(dict(version=2, timestamp_ms=1000000000000, session=sid, caller="a", dir="test"))
                event("user", "pinned-indicator")
                for i in range(count):
                    event("direct", f"old-operation-{i}")
                keep = file.tell()
                event("direct", "fresh-indicator")
                event("compaction", "summary-indicator", details=dict(first_kept_id=keep))
                event("done", "finished")
            results = []
            for i in range(samples + 1):
                server.sample = None
                server.started = time.perf_counter_ns()
                with subprocess.Popen([binary, "exec", "--session", sid, "--no-cursor", "check"],
                                      env=env, stdout=subprocess.PIPE,
                                      creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)) as proc:
                    server.pid = proc.pid
                    server.handle_request()
                    result = json.loads(proc.communicate(timeout=15)[0])
                    assert result["status"] == "done" and result["actions"] == 0, result
                    assert server.sample is not None
                    if i:
                        results.append(server.sample)
            times, peaks = zip(*results)
            log(archive_events=count, samples=samples, median_ms=round(statistics.median(times), 3),
                p95_ms=round(sorted(times)[math.ceil(.95 * samples) - 1], 3),
                median_peak_rss_mib=round(statistics.median(peaks), 2))


def benchmark_lookup(binary, samples):
    """Measure use --continue on a live connection with unrelated tasks."""
    with tempfile.TemporaryDirectory(prefix="cyberhand-lookup-") as home:
        caller = str(uuid.uuid4())
        env = dict(environment(home), CODEX_THREAD_ID=caller)
        with service(binary, env) as pid, connection(binary, env) as send:
            first = send("--no-cursor", "wait", "0")
            assert first["status"] == "ok", first
            sid = first["session"]
            root = Path(home) / "sessions"
            target = root / (sid + ".jsonl")
            template = target.read_bytes()
            assert json.loads(template.splitlines()[0])["caller"] == "CODEX_THREAD_ID:" + caller

            epoch = 1_700_000_000

            def measure(count, rank):
                # A successful wait appends a receipt. Reset its timestamp
                # outside the timed region so the same number of newer,
                # unrelated logs must be skipped on every request.
                stamp = epoch + (count - rank) * 4 + 2
                times = []
                for i in range(samples + 1):
                    os.utime(target, (stamp, stamp))
                    if i == 1:
                        before = resources(pid)
                    start = time.perf_counter_ns()
                    result = send("--continue", "--no-cursor", "wait", "0")
                    times.append((time.perf_counter_ns() - start) / 1e6)
                    assert result["status"] == "ok" and result["session"] == sid, result
                    assert result["execution"] == "daemon" and not result["cursor"], result
                after = resources(pid)
                first_ms = times.pop(0)
                log(sessions=count, rank=rank, samples=samples, first_ms=round(first_ms, 3),
                    median_ms=round(statistics.median(times), 3),
                    p95_ms=round(sorted(times)[math.ceil(.95 * samples) - 1], 3),
                    service_cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3), service=after)

            measure(1, 1)
            # Replace only equal-length UUIDs to preserve journal offsets.
            # Locks and cursor markers share the directory with task logs.
            for i in range(1, 1000):
                other = str(uuid.uuid4())
                path = root / (other + ".jsonl")
                data = template.replace(sid.encode(), other.encode(), 1)
                path.write_bytes(data.replace(caller.encode(), str(uuid.uuid4()).encode(), 1))
                path.chmod(0o600)
                stamp = epoch + i * 4
                os.utime(path, (stamp, stamp))
                path.with_suffix(".lock").touch()
                path.with_suffix(".cursor").write_text(str(uuid.uuid4()))
            for rank in (1, 32, 240):
                measure(1000, rank)


def benchmark_run(binary, samples, idle):
    """Include interpreter startup, then amortize it across real zero-delay batches."""
    with tempfile.TemporaryDirectory(prefix="cyberhand-run-") as home:
        root = Path(home)
        env = environment(root)
        flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
        sessions = root / "sessions"
        sessions.mkdir()

        def measure(label, sid, count):
            source = """
                for (let i = 0; i < args; i++)
                    await tools.computer_use({actions:[{type:"wait",ms:0}]})
                return args
            """
            command = [binary, "run", "--no-cursor", "--args", str(count), source]
            if sid:
                command.extend(["--session", sid])
            elapsed = []
            for _ in range(samples + 1):
                start = time.perf_counter_ns()
                result = subprocess.run(command, cwd=home, env=env, capture_output=True,
                                        timeout=60, creationflags=flags)
                elapsed.append((time.perf_counter_ns() - start) / 1e6)
                out = json.loads(result.stdout)
                assert result.returncode == 0 and out["status"] == "ok", out
                assert out["calls"] == out["executed"] == out["result"] == count
                if sid:
                    assert out["session"] == sid
            first, repeats = elapsed[0], elapsed[1:]
            log(script=label, calls_per_process=count, first_ms=round(first, 3), samples=samples,
                median_ms=round(statistics.median(repeats), 3),
                p95_ms=round(sorted(repeats)[math.ceil(.95 * samples) - 1], 3))

        measure("compute", None, 0)
        measure("first_desktop", None, 1)
        measure("repeat_desktop", None, 32)
        # A script may resume a long task. Each batch appends to the same
        # journal, so reading the entire prefix at every call is quadratic.
        sid = str(uuid.uuid4())
        path = sessions / (sid + ".jsonl")
        with path.open("wb") as file:
            header = dict(version=2, timestamp_ms=1000000000000, session=sid, caller="a", dir="test")
            file.write(json.dumps(header).encode() + b"\n")
            for _ in range(16384):
                event = dict(id=file.tell(), timestamp_ms=1100000000000, role="direct", text="wait")
                file.write(json.dumps(event).encode() + b"\n")
        measure("resume_16384", sid, 32)

        # Wait for the first committed action before sampling the process.
        # The second wait leaves the stop listener active without input.
        offset = path.stat().st_size
        code = """
            await tools.computer_use({actions:[{type:"wait",ms:0}]})
            await tools.computer_use({actions:[{type:"wait",ms:args}]})
            return true
        """
        command = [binary, "run", "--no-cursor", "--session", sid, "--args",
                   str(math.ceil((idle + 1) * 1000)), code]
        with subprocess.Popen(command, cwd=home, env=env, stdout=subprocess.PIPE, creationflags=flags) as p:
            deadline = time.monotonic() + 10
            while path.stat().st_size == offset:
                assert p.poll() is None and time.monotonic() < deadline
                time.sleep(.01)
            time.sleep(.25)
            before = resources(p.pid)
            time.sleep(idle)
            after = resources(p.pid)
            out = json.loads(p.communicate(timeout=10)[0])
            assert p.returncode == 0 and out.get("result") is True and out["executed"] == 2, out
            log(script="waiting", seconds=idle, idle_cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3),
                idle_start=before, idle_end=after)


def benchmark_agent(binary, samples, idle):
    """Separate startup, tool round trips and waiting with the stop listener armed."""
    class AgentPeer(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            data = self.rfile.read(int(self.headers["Content-Length"]))
            elapsed = (time.perf_counter_ns() - self.server.sent) / 1e6
            payload = json.loads(data)
            if serve_title(self, payload):
                return
            messages = payload["messages"]
            tool = next((m for m in reversed(messages) if m["role"] == "tool"), None)
            if tool:
                receipt = json.loads(tool["content"])
                assert receipt["status"] == "ok" and receipt["executed"] == 1, receipt
                repeats.append(elapsed)
            else:
                assert not repeats and b"benchmark-agent" in data
                starts.append(elapsed)
            done = len(repeats) == samples + 1
            if done:
                # The last desktop lease has been released. Withhold the final
                # reply to observe the listener without charging inference time.
                before = resources(proc.pid)
                time.sleep(idle)
                after = resources(proc.pid)
                log(wait_seconds=idle, idle_cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3),
                    idle_start=before, idle_end=after)
            name = "handoff" if done else "computer_use"
            args = dict(completed=True, text="ok") if done else dict(actions=[dict(type="wait", ms=0)])
            call = dict(type="function", id=f"c{len(repeats)}",
                        function=dict(name=name, arguments=json.dumps(args)))
            reply = dict(choices=[dict(finish_reason="tool_calls", message=dict(tool_calls=[call]))])
            body = json.dumps(reply).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.server.sent = time.perf_counter_ns()
            self.wfile.write(body)

    with tempfile.TemporaryDirectory(prefix="cyberhand-agent-") as home, \
            HTTPServer(("127.0.0.1", 0), AgentPeer) as server:
        server.timeout = 15
        # Keep even the largest accepted sample set in one context so a
        # summary request cannot be mistaken for a desktop round trip.
        provider = dict(base_url=f"http://127.0.0.1:{server.server_port}/v1",
                        models=[dict(id="test", context_window=1_000_000)])
        config = dict(agent=dict(model="local/test", shell=False), cursor=dict(enabled=False))
        (Path(home) / "models.json").write_text(json.dumps({"providers": {"local": provider}}))
        (Path(home) / "config.json").write_text(json.dumps(config))
        env = environment(home)
        env.update(HOME=home, USERPROFILE=home)
        if os.name == "nt":
            # The desktop lease uses the Windows profile's known cache folder.
            (Path(home) / "AppData/Local").mkdir(parents=True)
        starts, repeats = [], []
        server.sent = time.perf_counter_ns()
        with subprocess.Popen([binary, "agent", "benchmark-agent"], cwd=home, env=env,
                              stdout=subprocess.PIPE, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)) as proc:
            for _ in range(samples + 2):
                server.handle_request()
                if proc.poll() is not None:
                    break
            result = json.loads(proc.communicate(timeout=15)[0])
            assert result["status"] == "done" and len(starts) == 1 and len(repeats) == samples + 1, result
        log(startup_ms=round(starts[0], 3), first_desktop_ms=round(repeats[0], 3),
            samples=samples, median_ms=round(statistics.median(repeats[1:]), 3),
            p95_ms=round(sorted(repeats[1:])[math.ceil(.95 * samples) - 1], 3))


def capture_workers(pid):
    """Sample between bursts, keeping process discovery out of request timing."""
    if os.name != "nt":
        return {}
    import psutil
    workers = {}
    for child in psutil.Process(pid).children():
        try:
            # Include creation time so a reused PID cannot join two counters.
            workers[(child.pid, child.create_time())] = resources(child.pid)
        except psutil.NoSuchProcess:
            return None  # Expiry raced discovery. Do not report a zero cost.
    return workers


def benchmark_input(binary, samples):
    # This moves the pointer, scrolls a real widget and temporarily changes
    # the keyboard map. Never run this mode on the user's ordinary desktop.
    display = os.environ.get("DISPLAY", "").split(".")[0]
    if not (__debug__ and sys.platform == "linux" and display.startswith(":") and display[1:].isdigit()):
        raise SystemExit("Input measurements require a private Xvfb and enabled assertions")
    pid = int(Path(f"/tmp/.X{display[1:]}-lock").read_text())
    assert Path(f"/proc/{pid}/exe").resolve().name == "Xvfb"
    from concurrent.futures import ThreadPoolExecutor
    import tkinter as tk
    from gestures import Keyboard

    window = tk.Tk()
    window.geometry("1200x700+50+50")
    field = tk.Text(window, wrap="char")
    field.pack(fill="both", expand=True)
    window.update()
    field.focus_force()
    window.update()
    keyboard = Keyboard()
    original = keyboard.rows()
    focus = keyboard.focus()
    assert focus > 1 and not keyboard.held() and not keyboard.buttons()
    at = (field.winfo_rootx() + 100, field.winfo_rooty() + 100)
    assert window.winfo_containing(*at) == field
    ticks = []
    field.bind("<ButtonPress-5>", lambda e: ticks.append((e.x_root, e.y_root)))
    texts = {
        "short": "CyberHand 27",
        "plain": "cyberhand test1\n" * 32,
        "shift": "ASDFGHJK 769?!X\n" * 32,
        "repeated": "中文" * 64,
        "distinct": "".join(chr(0x4e00 + i) for i in range(80)),
        "sentence": "测试自动化桌面输入，检查按键顺序和中文恢复。切换窗口时必须停止，不得把文字发给新的目标。" * 2,
        # Repeated words separated by native keys span several lookaheads.
        "mixed": "你好，CyberHand 123！ 现在进行测试，xyz。" * 8,
    }
    cases = {name: ("text", text) for name, text in texts.items()}
    for steps in (10, 100):
        cases[f"scroll-{steps}"] = ("scroll", "0", str(steps), "--at", *map(str, at))
    with tempfile.TemporaryDirectory(prefix="cyberhand-input-") as home, ThreadPoolExecutor(1) as worker:
        env = environment(home)
        with service(binary, env) as daemon, connection(binary, env) as send:
            sid = send("--no-cursor", "wait", "0")["session"]

            # Time only the bridge round trip. The GUI thread continues
            # consuming key and mapping events while the bridge is busy.
            def measure(args):
                start = time.perf_counter_ns()
                reply = send("--no-cursor", "--session", sid, *args)
                elapsed = (time.perf_counter_ns() - start) / 1e6
                assert reply["status"] == "ok" and reply["session"] == sid, reply
                return elapsed

            for name, args in cases.items():
                times = []
                typing = args[0] == "text"
                if not typing:
                    # Leave enough content that even 100 wheel steps
                    # have a visible effect without hitting the end.
                    field.delete("1.0", "end")
                    field.insert("1.0", "CyberHand input test\n" * 1000)
                for i in range(samples + 1):
                    if typing:
                        field.delete("1.0", "end")
                    else:
                        field.yview_moveto(0)
                        ticks.clear()
                    window.update()
                    assert window.focus_get() == field and keyboard.focus() == focus
                    if i == 1:
                        before = resources(daemon)
                    deadline = time.monotonic() + 15
                    pending = worker.submit(measure, args)
                    while not pending.done():
                        assert time.monotonic() < deadline, (name, i)
                        window.update()
                        time.sleep(.00025)
                    window.update()
                    elapsed = pending.result()
                    if typing:
                        assert field.get("1.0", "end-1c") == args[1], (name, i)
                    else:
                        assert ticks == [at] * int(args[2]) and field.yview()[0] > 0, (name, i, ticks)
                    assert not keyboard.held() and not keyboard.buttons() and keyboard.rows() == original
                    if i:
                        times.append(elapsed)
                    else:
                        first = elapsed
                after = resources(daemon)
                case = dict(text=name, characters=len(args[1])) if typing else dict(scroll_steps=int(args[2]))
                log(**case, samples=samples, first_ms=round(first, 3),
                    median_ms=round(statistics.median(times), 3),
                    p95_ms=round(sorted(times)[math.ceil(.95 * samples) - 1], 3),
                    service_cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3), service=after)
    keyboard.close(keyboard.display)
    window.destroy()


def benchmark(binary, samples, stress, idle, move):
    with tempfile.TemporaryDirectory(prefix="cyberhand-bench-") as home:
        env = environment(home)

        def launch(*args):
            return invoke(binary, env, *args)

        # Compare the same ID and JPEG delivery across all three paths. A new
        # client process is included in every CLI sample, even with a service.
        start = time.perf_counter_ns()
        first = launch("screenshot")
        sid = first["session"]
        log(platform=sys.platform, screen=[first["width"], first["height"]],
            initial_screenshot_ms=round((time.perf_counter_ns() - start) / 1e6, 3))
        cases = [["--no-cursor", "wait", "0"], ["wait", "0"], ["pointer"], ["screenshot"]]
        # Use the primary's actual origin. On a multi-output desktop (0,0)
        # can refer to another monitor or a gap. Keep the crop size fixed
        # so the recorded workload has the same meaning across machines.
        if first["width"] >= 320 and first["height"] >= 200:
            cases.append(["screenshot", "--region", *map(str, first["origin"]), "320", "200"])
        if move:
            cases.append(["move", "100", "100"])
        # A connected summary flips between action and waiting captions.
        # Keep each action identical so that repeated drawing can be
        # compared separately from the changing styles in the stress test.
        cases.append(["--cursor-detail", "summary", "wait", "0"])

        def measure(mode, send, pid=None):
            for case in cases:
                times = []
                # The service CPU clock is coarse, especially for fast IPC.
                # Record the aggregate delta across the measured burst only.
                # The OS high-water mark covers transient capture allocations
                # missed by sampling the resident set after each operation.
                usage = {}
                capture = pid is not None and case[0] == "screenshot" and os.name == "nt"
                for i in range(samples + 1):
                    if pid is not None and i == 1:
                        before = resources(pid)
                        if capture:
                            workers = capture_workers(pid)
                    if case[0] == "move":
                        case[1] = str(100 + i % 2)
                    begin = time.perf_counter_ns()
                    result = send("--session", sid, *case)
                    elapsed = (time.perf_counter_ns() - begin) / 1e6
                    assert result["status"] == "ok", (case, result.get("error", result["status"]))
                    if case[0] == "--cursor-detail":
                        assert result["cursor"], result
                    if case[0] == "pointer":
                        assert "session" not in result and len(result["data"]["at"]) == 2
                    else:
                        assert result["session"] == sid
                    if case[:2] == ["screenshot", "--region"]:
                        assert result["origin"] == first["origin"]
                        assert (result["width"], result["height"]) == (320, 200)
                    assert result["execution"] == ("once" if mode == "once" else "daemon")
                    if i:  # Discard the first request on each path.
                        times.append(elapsed)
                    else:
                        first_ms = elapsed
                if pid is not None:
                    after = resources(pid)
                    usage = dict(service_cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3),
                                 service=after)
                    if capture:
                        ends = capture_workers(pid)
                        usage["workers"] = list(ends.values()) if ends is not None else None
                        # A high-water mark belongs to one process. Simultaneous
                        # RSS samples can be summed, independent peaks cannot.
                        if ends is not None:
                            usage["group_rss_mib"] = round(after["rss_mib"] + sum(
                                w["rss_mib"] for w in ends.values()), 2)
                        if workers is not None and ends is not None and workers.keys() == ends.keys():
                            usage["group_cpu_ms"] = round(usage["service_cpu_ms"] + sum(
                                ends[k]["cpu_ms"] - w["cpu_ms"] for k, w in workers.items()), 3)
                        else:
                            usage["group_cpu_ms"] = None
                log(mode=mode, action=" ".join(case), samples=samples,
                    first_ms=round(first_ms, 3), **usage,
                    median_ms=round(statistics.median(times), 3),
                    p95_ms=round(sorted(times)[math.ceil(.95 * samples) - 1], 3))

        measure("once", launch)
        with service(binary, env) as pid:
            log(new_service=resources(pid))
            # Isolate the first Latin and CJK labels from screenshot buffers.
            # One connection keeps the native window warm across all three
            # steps. Report RSS from the service, excluding the bridge.
            with connection(binary, env) as send:
                for detail in ("pointer", "name", "summary"):
                    begin = time.perf_counter_ns()
                    result = send("--session", sid, "--cursor-detail", detail, "wait", "0")
                    elapsed = (time.perf_counter_ns() - begin) / 1e6
                    assert result["status"] == "ok" and result["cursor"] and result["session"] == sid
                    log(first_cursor=detail, elapsed_ms=round(elapsed, 3), service=resources(pid))
            measure("daemon_cli", launch, pid)
            with connection(binary, env) as send:
                measure("connect", send, pid)
                log(before_stress=resources(pid))
                for i in range(stress):
                    # Include occasional Chinese summaries and badge-free
                    # pointers to catch growth on appearance changes.
                    detail = ("summary", "pointer", "name")[i % 3]
                    result = send("--session", sid, "--cursor-detail", detail, "wait", "0")
                    assert result["status"] == "ok" and result["execution"] == "daemon"
                log(stress=stress, after_stress=resources(pid))
                # A live cursor waits on input events. Measure this separately
                # from the service after the owning connection has closed.
                time.sleep(1)
                observe_idle(pid, idle, connected=True)
            # Let short-lived UI/encoder resources expire before observing the
            # event-driven steady state. Read counters only at the two ends.
            time.sleep(3)
            observe_idle(pid, idle, connected=False)


def benchmark_annotations(binary, samples, idle):
    """Time one small, click-through arrow. Never send input to the desktop."""
    def report(mode, times):
        log(annotation=mode, samples=len(times), median_ms=round(statistics.median(times), 3),
            p95_ms=round(sorted(times)[math.ceil(.95 * len(times)) - 1], 3))

    with tempfile.TemporaryDirectory(prefix="cyberhand-ink-") as home:
        env = environment(home)
        sid = str(uuid.uuid4())
        args = ["--session", sid, "annotate", "arrow", "30", "30", "78", "54"]
        # A one-shot process owns its window through expiry. Include that
        # explicit lifetime in the measurement rather than subtracting it.
        once = []
        for _ in range(samples):
            start = time.perf_counter_ns()
            reply = invoke(binary, env, "--once", *args, "--duration-ms", "8")
            once.append((time.perf_counter_ns() - start) / 1e6)
            assert reply["execution"] == "once" and not reply["data"]["visible"]
        report("once_including_8ms", once)

        # Each initial paint starts its own native owner, hook and service.
        # Stopping a private service is outside the timed interval.
        cold = []
        for _ in range(samples):
            assert not invoke(binary, env, "daemon", "status")["running"]
            try:
                start = time.perf_counter_ns()
                reply = invoke(binary, env, *args)
                cold.append((time.perf_counter_ns() - start) / 1e6)
                assert reply["execution"] == "daemon" and reply["data"]["visible"]
            finally:
                invoke(binary, env, "daemon", "stop")
        report("cold_daemon", cold)

        with service(binary, env) as pid:
            log(baseline=resources(pid))
            stroke = invoke(binary, env, *args)["data"]["results"][0]["id"]
            with connection(binary, env) as send:
                times = []
                for i in range(samples + 1):
                    start = time.perf_counter_ns()
                    reply = send("--session", sid, "annotate", "move",
                                 "1" if i % 2 == 0 else "-1", "0", "--id", stroke)
                    times.append((time.perf_counter_ns() - start) / 1e6)
                    assert reply["status"] == "ok" and not reply["cursor"], reply
                    assert reply["data"]["results"][0]["strokes"][0]["id"] == stroke
                report("connected_move", times[1:])
            log(visible=resources(pid))
            observe_idle(pid, idle, connected=False)
            invoke(binary, env, "--session", sid, "annotate", "clear")
            log(cleared=resources(pid))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--samples", type=int, default=24)
    parser.add_argument("--stress", type=int, default=200)
    parser.add_argument("--idle", type=float, default=8)
    parser.add_argument("--move", action="store_true")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--resume", action="store_true", help="only benchmark exec journal recovery")
    mode.add_argument("--lookup", action="store_true", help="measure use --continue in a large task directory")
    mode.add_argument("--xvfb-input", action="store_true", help="type and scroll in a Tk widget on a private Xvfb")
    mode.add_argument("--agent", action="store_true", help="measure local agent startup, wait tools and idle cost")
    mode.add_argument("--run", action="store_true", help="measure JS startup, repeated desktop batches and stop listening")
    mode.add_argument("--annotations", action="store_true", help="show and time a small click-through arrow")
    args = parser.parse_args()
    if args.samples < 1 or args.stress < 0 or args.idle < 0:
        parser.error("expected at least one sample and non-negative stress and idle durations")
    if args.annotations:
        benchmark_annotations(str(args.binary.resolve()), args.samples, args.idle)
    elif args.run:
        if args.idle > 59:
            parser.error("run requires an idle time up to 59 seconds")
        benchmark_run(str(args.binary.resolve()), args.samples, args.idle)
    elif args.agent:
        if args.samples > 254 or args.idle >= 120:
            parser.error("agent requires at most 254 samples and an idle time below the 120-second request timeout")
        benchmark_agent(str(args.binary.resolve()), args.samples, args.idle)
    elif args.xvfb_input:
        benchmark_input(str(args.binary.resolve()), args.samples)
    elif args.resume:
        benchmark_resume(str(args.binary.resolve()), args.samples)
    elif args.lookup:
        benchmark_lookup(str(args.binary.resolve()), args.samples)
    else:
        benchmark(str(args.binary.resolve()), args.samples, args.stress, args.idle, args.move)
