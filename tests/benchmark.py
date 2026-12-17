"""Measure desktop performance or session recovery in a disposable profile.

Run on an idle desktop. Only --move changes the pointer position, so reserve
that option for a disposable display. Windows resource counters require psutil.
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
                before = resources(pid)
                time.sleep(idle)
                after = resources(pid)
                log(connected_idle_seconds=idle, idle_cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3),
                    idle_start=before, idle_end=after)
            # Let short-lived UI/encoder resources expire before observing the
            # event-driven steady state. Read counters only at the two ends.
            time.sleep(3)
            before = resources(pid)
            time.sleep(idle)
            after = resources(pid)
            log(idle_seconds=idle, idle_cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3),
                idle_start=before, idle_end=after)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--samples", type=int, default=24)
    parser.add_argument("--stress", type=int, default=200)
    parser.add_argument("--idle", type=float, default=8)
    parser.add_argument("--move", action="store_true")
    parser.add_argument("--resume", action="store_true", help="only benchmark exec journal recovery")
    args = parser.parse_args()
    if args.samples < 1 or args.stress < 0 or args.idle < 0:
        parser.error("expected at least one sample and non-negative stress and idle durations")
    if args.resume:
        benchmark_resume(str(args.binary.resolve()), args.samples)
    else:
        benchmark(str(args.binary.resolve()), args.samples, args.stress, args.idle, args.move)
