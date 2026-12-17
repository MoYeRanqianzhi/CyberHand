"""Measure end-to-end use latency and the idle service in a disposable profile.

Run on an idle desktop. Only --move changes the pointer position, so reserve
that option for a disposable display. Windows resource counters require psutil.
"""
import argparse
import json
import math
import os
from pathlib import Path
import statistics
import sys
import tempfile
import time

from resident import connection, environment, invoke, service


def resources(pid):
    """Sample the service alone, excluding the bridge and the test runner."""
    if os.name == "nt":
        import psutil
        p = psutil.Process(pid)
        with p.oneshot():
            t = p.cpu_times()
            cpu = t.user + t.system
            rss = p.memory_info().rss
            threads, handles = p.num_threads(), p.num_handles()
    else:
        proc = Path("/proc") / str(pid)
        # comm may contain spaces, so start at the state field after ')'.
        stat = (proc / "stat").read_text().rsplit(")", 1)[1].split()
        cpu = (int(stat[11]) + int(stat[12])) / os.sysconf("SC_CLK_TCK")
        rss = int(stat[21]) * os.sysconf("SC_PAGE_SIZE")
        threads, handles = int(stat[17]), len(list((proc / "fd").iterdir()))
    return dict(cpu_ms=round(cpu * 1000, 3), rss_mib=round(rss / 2**20, 2),
                threads=threads, handles_or_fds=handles)


def log(**fields):
    print(json.dumps(fields), flush=True)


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

        def measure(mode, send):
            for case in cases:
                times = []
                for i in range(samples + 1):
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
                log(mode=mode, action=" ".join(case), samples=samples,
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
            measure("daemon_cli", launch)
            with connection(binary, env) as send:
                measure("connect", send)
                log(before_stress=resources(pid))
                for i in range(stress):
                    # Include occasional Chinese summaries and badge-free
                    # pointers to catch growth on appearance changes.
                    detail = ("summary", "pointer", "name")[i % 3]
                    result = send("--session", sid, "--cursor-detail", detail, "wait", "0")
                    assert result["status"] == "ok" and result["execution"] == "daemon"
                log(stress=stress, after_stress=resources(pid))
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
    args = parser.parse_args()
    if args.samples < 1 or args.stress < 0 or args.idle < 0:
        parser.error("expected at least one sample and non-negative stress and idle durations")
    benchmark(str(args.binary.resolve()), args.samples, args.stress, args.idle, args.move)
