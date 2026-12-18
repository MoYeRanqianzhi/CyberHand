"""Validate live Windows frames, worker isolation and post-burst memory.

Run on an idle, unobscured desktop. The small non-activating test window
changes color. No input is injected and no desktop images are retained.
"""
import argparse
from contextlib import contextmanager
import ctypes as c
import ctypes.wintypes as w
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from PIL import Image
import psutil

from benchmark import log, resources
from displays import bind, ptr
from resident import connection, environment, flags, service


@contextmanager
def marker(display):
    user, gdi = c.windll.user32, c.windll.gdi32
    assert user.SetThreadDpiAwarenessContext(ptr(-4))
    foreground = bind(user, "GetForegroundWindow", ptr)
    active = foreground()
    last = (w.DWORD * 2)(8, 0)

    def idle():
        assert user.GetLastInputInfo(c.byref(last))
        age = (c.windll.kernel32.GetTickCount() - last[1]) & 0xffffffff
        assert age > 3000 and foreground() == active, "desktop in use"

    idle()
    # If the pointer is on this display, place the fixture under it without
    # moving it. A baked-in pointer would break the uniform color check.
    ox, oy = display["origin"]
    width, height = display["width"], display["height"]
    point = w.POINT()
    assert user.GetCursorPos(c.byref(point))
    covers = 110 <= point.x - ox < width - 110 and 110 <= point.y - oy < height - 110
    # Window placement and GDI use signed desktop coordinates. Pixel
    # probes on a screenshot are local to the selected display.
    cx, cy = (point.x, point.y) if covers else (ox + 176, oy + 176)
    create = bind(user, "CreateWindowExW", ptr, w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD,
                  c.c_int, c.c_int, c.c_int, c.c_int, ptr, ptr, ptr, ptr)
    get_dc = bind(user, "GetDC", ptr, ptr)
    brush = bind(gdi, "GetStockObject", ptr, c.c_int)
    # One WS_EX_NOACTIVATE popup avoids animation and stacking races between
    # two windows. Read back a point on the composed desktop before each shot.
    hwnd = ptr(create(0x080000A8, "STATIC", "", 0x80000006, cx - 48, cy - 48, 96, 96,
                      None, None, None, None))
    assert hwnd
    user.ShowWindow(hwnd, 4)
    user.UpdateWindow(hwnd)
    paint, desktop = ptr(get_dc(hwnd)), ptr(get_dc(None))
    try:
        assert paint and desktop
        time.sleep(.2)

        def fill(white, split=False):
            idle()
            color = 0xFFFFFF if white else 0
            assert user.FillRect(paint, c.byref(w.RECT(0, 0, 96, 96)), ptr(brush(0 if white else 4)))
            if split:
                assert user.FillRect(paint, c.byref(w.RECT(0, 0, 48, 96)), ptr(brush(4 if white else 0)))
            assert gdi.GdiFlush()
            for _ in range(12):
                assert c.windll.dwmapi.DwmFlush() == 0
                if gdi.GetPixel(desktop, cx, cy) == color and (
                        not split or (gdi.GetPixel(desktop, cx - 24, cy) == 0xFFFFFF - color
                                      and gdi.GetPixel(desktop, cx + 24, cy) == color)):
                    return
            raise AssertionError("marker obscured or not presented")

        yield fill, cx - ox, cy - oy, covers
        idle()
    finally:
        user.ReleaseDC(None, desktop)
        user.ReleaseDC(hwnd, paint)
        user.DestroyWindow(hwnd)


def protocol(binary, env, display):
    """Malformed, oversized and incomplete headers must not start a capture."""
    def run(data):
        return subprocess.run([binary, "_capture"], env=env, input=data, capture_output=True,
                              creationflags=flags, timeout=10)

    for invalid in (b"not-json\n", b"x" * 1024 + b"\n", b"[]"):
        reply = run(invalid)
        assert reply.returncode != 0 and not reply.stdout
    region = dict(at=display["origin"], size=[display["width"] + 1, display["height"]])
    reply = run(json.dumps([display, region]).encode() + b"\n")
    assert reply.returncode == 0 and reply.stdout[:1] == b"\0"
    assert 0 < int.from_bytes(reply.stdout[1:5], "little") == len(reply.stdout) - 5 <= 1024
    # Close the receiving side without draining the payload. A writer must
    # notice the disconnect instead of hanging on the remaining JPEG.
    region["size"][0] -= 1
    with subprocess.Popen([binary, "_capture"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          env=env, creationflags=flags) as p:
        p.stdin.write(json.dumps([display, region]).encode() + b"\n")
        p.stdin.flush()
        assert p.stdout.read(1) == b"\1"
        p.stdout.close()
        p.stdin.close()
        p.wait(timeout=10)


def sample(p):
    counters = resources(p.pid)
    counters["uss_mib"] = round(p.memory_full_info().uss / 2**20, 2)
    return counters


def exercise(binary):
    with tempfile.TemporaryDirectory(prefix="cyberhand-capture-") as root:
        env = environment(root)
        with service(binary, env) as pid, connection(binary, env) as send:
            parent = psutil.Process(pid)
            outputs = send("list-displays")["data"]["displays"]
            primary = next(d for d in outputs if d["primary"])
            w0, h0 = primary["width"], primary["height"]
            assert w0 >= 1024 and h0 >= 640, "requires a primary of at least 1024x640"
            protocol(binary, env, primary)
            sid = send("--no-cursor", "wait", "0")["session"]
            log(outputs=len(outputs), initial=sample(parent))

            def shot(output, crop=None, white=None, probes=()):
                args = ["--region", *map(str, crop)] if crop else []
                reply = send("--session", sid, "--no-cursor", "--display", output["id"],
                             "screenshot", *args)
                assert reply["status"] == "ok", reply.get("error")
                x, y, width, height = crop or (0, 0, output["width"], output["height"])
                ox, oy = output["origin"]
                assert reply["origin"] == [ox + x, oy + y] and reply["display"] == output["id"]
                assert (reply["width"], reply["height"]) == (width, height)
                assert Path(reply["path"]).is_relative_to(root)
                with Image.open(reply["path"]) as image:
                    assert image.size == (width, height)
                    if white is not None:
                        probes = [(cx, cy, 28, white)]
                    for px, py, radius, light in probes:
                        u, v = px - x, py - y
                        assert radius <= u <= width - radius and radius <= v <= height - radius
                        tile = image.crop((u - radius, v - radius, u + radius, v + radius))
                        assert all(lo >= 247 if light else hi <= 8 for lo, hi in tile.getextrema()), (
                            "stale or shifted frame", crop, px, py, light)

            # A small cold request should not pay for a second process.
            shot(primary, (1, 3, 31, 17))
            # Keep the scene fixed while alternating origins. Repainting a
            # uniform marker could let a worker reading the old crop pass.
            with marker(primary) as (fill, cx, cy, _):
                fill(True, split=True)
                probes = [(cx - 24, cy, 12, False), (cx + 24, cy, 12, True)]
                for width, height in [(32, 32), (32, 32), (31, 33), (33, 31)]:
                    for probe in probes:
                        shot(primary, (probe[0] - width // 2, cy - height // 2, width, height),
                             probes=[probe])
            assert not parent.children()
            snapshots = []
            for burst in range(3):
                with marker(primary) as (fill, cx, cy, covers):
                    # Odd widths exercise padded staging rows. The second
                    # origin forces a rebind without changing the dimensions.
                    odd = ((w0 - 64) | 1, (h0 - 64) | 1)
                    crop = [None, (9, 19, *odd), None][burst]
                    peak = 0
                    for frame in range(24):
                        white = frame % 2 == 0
                        fill(white)
                        shot(primary, crop, white)
                        if frame == 0:
                            worker, = parent.children()
                            assert worker.exe() == parent.exe()
                        peak = max(peak, worker.memory_info().rss + parent.memory_info().rss)
                    active = sample(parent)
                    capture = sample(worker)
                    log(burst=burst, frames=24, crop=crop, covers_pointer=covers, service=active, worker=capture,
                        sampled_group_max_mib=round(peak / 2**20, 2))
                    fill(True, split=True)
                    probes = [(cx - 24, cy, 12, False), (cx + 24, cy, 12, True)]
                    for at in [(9, 19), (41, 23)] * 2:
                        shot(primary, (*at, *odd), probes=probes)
                    assert parent.children() == [worker]
                for other in outputs:
                    if other == primary:
                        continue
                    if min(other["width"], other["height"]) >= 256:
                        # Switch between equal-sized crops so a size change
                        # alone cannot invalidate the previous binding.
                        with marker(other) as (paint, x, y, covers):
                            shot(primary, (0, 0, 96, 96))
                            for white in [False, True]:
                                paint(white)
                                shot(other, (x - 48, y - 48, 96, 96), probes=[(x, y, 28, white)])
                            shot(other, probes=[(x, y, 28, True)])
                            log(burst=burst, secondary_origin=other["origin"], covers_pointer=covers)
                    else:
                        shot(other)
                    assert parent.children() == [worker], "switch restarted the capture process"
                shot(primary)
                assert parent.children() == [worker], "return to primary restarted the capture process"
                end = time.monotonic()
                for delay in ([1, 3, 13] if burst == 2 else [1]):
                    time.sleep(max(0, end + delay - time.monotonic()))
                    assert not parent.children() and not worker.is_running(), "idle capture worker"
                    idle = sample(parent)
                    log(burst=burst, idle_seconds=delay, service=idle)
                    if delay == 1:
                        snapshots.append(idle)

            # Allow lazy system initialization and heap rounding while
            # catching leaked per-burst surfaces, threads and pipe handles.
            for key, tolerance in [("rss_mib", 5), ("uss_mib", 3), ("handles_or_fds", 5), ("threads", 1)]:
                assert snapshots[-1][key] <= snapshots[0][key] + tolerance, (key, snapshots)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--interactive", action="store_true")
    args = parser.parse_args()
    if os.name != "nt" or not args.interactive:
        parser.error("requires --interactive on an idle Windows desktop")
    exercise(str(args.binary.resolve()))
