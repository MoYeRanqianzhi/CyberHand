"""Compile a native host outside the workspace and exercise the C ABI.

Pass the release DLL or SO. Default checks observe displays without
injecting any input. --xvfb also exercises cancellation, the physical
stop path, and AT-SPI on a private test desktop with GTK and D-Bus.
"""
import argparse
import ctypes as c
import json
import math
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

root = Path(__file__).resolve().parents[1]
ffi = root / "crates/computer-use-ffi"
sys.path.insert(0, str(ffi / "examples"))
sys.path.insert(0, str(ffi))
from capture import ABI, OK, ERROR, STOPPED, CANCELLED, Frame, Ptr, execute, load, unpack
from bundle import verify
from benchmark import resources


def native(host, source, env):
    lib = Path(shutil.copy2(source, host))
    shutil.copy2(ffi / "include/cyberhand.h", host)
    example = Path(shutil.copy2(ffi / "examples/capture.c", host))
    py = Path(shutil.copy2(ffi / "examples/capture.py", host))
    exe = host / ("capture.exe" if os.name == "nt" else "capture")
    assert verify(lib) == ABI
    if os.name == "nt":
        if shutil.which("gcc"):
            cmd = ["gcc", "-std=c11", "-Wall", "-Wextra", "-Werror", example, lib, "-o", exe]
        else:
            archive = Path(shutil.copy2(str(source) + ".lib", host))
            cmd = ["cl", "/nologo", "/std:c11", "/W4", "/WX", "/MT", example, archive, "/Fe:capture.exe"]
    else:
        cmd = ["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", example, "-L.",
               "-lcyberhand_computer_use", "-Wl,-rpath,$ORIGIN", "-o", exe]
    subprocess.run(cmd, cwd=host, check=True)
    state = host / "separate-state"
    state.mkdir()
    for command in ([exe, state], [sys.executable, "-B", py, lib]):
        subprocess.run(command, cwd=host, env=env, timeout=45, check=True)
    assert len(list(state.glob("sessions/*.jsonl"))) == 1
    assert not list(host.rglob("*.jpg"))


def controller(lib, home):
    path = str(home).encode()
    pc = Ptr()
    unpack(lib, lib.ch_open(ABI, path, len(path), c.byref(pc)))
    return pc


def timings(label, values):
    print(label, "n", len(values), "p50/p95 (ms)", round(statistics.median(values), 4),
          round(sorted(values)[math.ceil(.95 * len(values)) - 1], 4))


def exercise(lib, home, targets):
    pc, stream = Ptr(), Ptr()
    unpack(lib, lib.ch_open(ABI + 1, None, 0, c.byref(pc)), ERROR)
    unpack(lib, lib.ch_capture_open(ABI + 1, None, 0, c.byref(stream)), ERROR)
    assert not pc and not stream
    start = time.perf_counter()
    pc = controller(lib, home)
    cold = (time.perf_counter() - start) * 1000
    full = execute(lib, pc, {"kind": "list-displays"})[0]["data"]["displays"]
    assert full and any(d["primary"] for d in full)
    if targets:
        assert {tuple(d["origin"]) for d in full} == set(targets)
    for bad, n in [(None, 9), (b"{}", 2**30), (b"\xff", 1), (b"{}", 2)]:
        unpack(lib, lib.ch_execute(pc, bad, n, None), ERROR)
    nested = b'{"action":{"kind":"coordinate","action":' + b'{"type":"modified","modifiers":["shift"],"action":' * 256
    nested += b'{"type":"wait","duration_ms":0}' + b'}' * 258
    unpack(lib, lib.ch_execute(pc, nested, len(nested), None), ERROR)
    with ThreadPoolExecutor(max_workers=1) as pool:
        assert pool.submit(lib.ch_close, pc).result() == ERROR
        pool.submit(execute, lib, pc, {"kind": "pointer"}, None, None, ERROR).result()
    first = None
    for display in full:
        origin = display["origin"]
        crop = {"at": [0, 0], "size": [64, 48]}
        action = dict(kind="screenshot-region", action=crop)
        options = {"display": display["id"], "no_cursor": True}
        start = time.perf_counter_ns()
        info, jpeg = execute(lib, pc, action, options)
        duration = (time.perf_counter_ns() - start) / 1e6
        if first is None:
            first = duration
        assert info["origin"] == origin and info["display"] == display["id"]
        assert jpeg[:2] == b"\xff\xd8" and jpeg[-2:] == b"\xff\xd9"
        if targets:
            from io import BytesIO
            from PIL import Image
            rgb = Image.open(BytesIO(jpeg)).convert("RGB").getpixel((20, 20))
            assert max(abs(v - targets[tuple(origin)]) for v in rgb) < 3, (origin, rgb, targets)
        options["session"] = info["session"]
        resumed = execute(lib, pc, action, dict(display=display["id"], no_cursor=True, resume=True))
        assert resumed[0]["session"] == info["session"]
        samples = []
        for _ in range(60):
            start = time.perf_counter_ns()
            data, frame = execute(lib, pc, action, options)
            samples.append((time.perf_counter_ns() - start) / 1e6)
            assert data["session"] == info["session"] and len(frame) > 100
        timings("JPEG with task and Python JSON", samples)
        raw = json.dumps(dict(display=display["id"], region=dict(at=origin, size=[64, 48]))).encode()
        metadata, _ = unpack(lib, lib.ch_capture_open(ABI, raw, len(raw), c.byref(stream)))
        assert metadata["origin"] == origin
        view = Frame()
        samples = []
        for _ in range(120):
            start = time.perf_counter_ns()
            assert lib.ch_capture_next(stream, c.byref(view)) == OK
            samples.append((time.perf_counter_ns() - start) / 1e6)
            assert [view.x, view.y] == origin and view.stride == 256
            assert view.pixels.data and view.pixels.len == 48 * 256
            if targets:
                assert c.string_at(view.pixels.data + 20 * 256 + 80, 3) == bytes([targets[tuple(origin)]]) * 3
        timings("Borrowed BGRA", samples[1:])
        assert lib.ch_capture_close(stream) == OK
    print("controller ms", round(cold, 4), "first JPEG ms", round(first, 4))
    bad = b'{"region":{"at":[0,0],"size":[-1,32]}}'
    unpack(lib, lib.ch_capture_open(ABI, bad, len(bad), c.byref(stream)), ERROR)
    assert not stream
    # Reading an image after the controller closes checks ownership.
    cmd = json.dumps({"action": action, "options": options}).encode()
    last = lib.ch_execute(pc, cmd, len(cmd), None)
    assert lib.ch_close(pc) == OK
    assert unpack(lib, last)[1][:2] == b"\xff\xd8"
    before = resources(os.getpid())
    for _ in range(40):
        pc = controller(lib, home)
        unpack(lib, lib.ch_capture_open(ABI, raw, len(raw), c.byref(stream)))
        assert lib.ch_capture_next(stream, c.byref(view)) == OK
        assert lib.ch_capture_close(stream) == OK and lib.ch_close(pc) == OK
    after = resources(os.getpid())
    assert after["handles_or_fds"] <= before["handles_or_fds"] + 3, (before, after)
    print("40 create/read/close cycles", before, after)
    assert not list(home.rglob("*.jpg"))


def interrupt(lib, home):
    # Use a separate X connection as a physical keyboard fixture. This
    # doubles as an independent observer of key release on cancellation.
    x = c.CDLL("libX11.so.6")
    xt = c.CDLL("libXtst.so.6")
    x.XOpenDisplay.restype = Ptr
    d = Ptr(x.XOpenDisplay(None))
    x.XKeysymToKeycode.restype = c.c_ubyte
    shift = x.XKeysymToKeycode(d, 0xffe1)
    esc = x.XKeysymToKeycode(d, 0xff1b)
    assert d and shift and esc
    keys = (c.c_ubyte * 32)()

    def held():
        x.XQueryKeymap(d, keys)
        return bool(keys[shift // 8] & (1 << (shift % 8)))

    def hold(signal, expected):
        pc = controller(lib, home)
        try:
            action = dict(kind="coordinate", action=dict(type="hold", key="shift", duration_ms=5000))
            return execute(lib, pc, action, dict(no_cursor=True), signal, expected)[0]
        finally:
            assert lib.ch_close(pc) == OK

    with ThreadPoolExecutor(max_workers=1) as pool:
        for expected in (CANCELLED, STOPPED):
            signal = lib.ch_cancel_new()
            assert signal and not held()
            job = pool.submit(hold, signal, expected)
            deadline = time.monotonic() + 3
            while not held() and time.monotonic() < deadline:
                if job.done():
                    raise AssertionError(job.result())
                time.sleep(.003)
            assert held()
            start = time.perf_counter()
            if expected == CANCELLED:
                assert lib.ch_cancel(signal) == OK
            else:
                for _ in range(2):
                    for down in (1, 0):
                        xt.XTestFakeKeyEvent(d, esc, down, 0)
                x.XSync(d, False)
            info = job.result(timeout=3)
            assert info["reason"] == ("cancelled" if expected == CANCELLED else "user_stop")
            assert not info.get("cleanup_errors") and not held(), info
            print(info["reason"], "released after ms", round((time.perf_counter()-start)*1000, 2))
            assert lib.ch_cancel_free(signal) == OK
    x.XCloseDisplay(d)


def accessible(lib, home):
    # Reuse the native GTK fixture, including its independent state check.
    import accessibility as fixture
    fixture.settle()

    def control():
        pc = controller(lib, home)
        try:
            options = {"app": fixture.title, "no_cursor": True}
            found = dict(type="find", role="checkbox", name=fixture.labels[0])
            result = execute(lib, pc, dict(kind="accessibility", action=found), options)[0]
            node, = result["data"]["nodes"]
            options["session"] = result["session"]
            for op in ("check", "read"):
                action = dict(type=op, ref=node["ref_id"])
                result = execute(lib, pc, dict(kind="accessibility", action=action), options)[0]
            assert result["data"]["node"]["checked"]
        finally:
            assert lib.ch_close(pc) == OK

    with ThreadPoolExecutor(max_workers=1) as pool:
        future = pool.submit(control)
        while not future.done():
            fixture.pump()
            time.sleep(.003)
        future.result()
    assert fixture.toggle(fixture.controls[0])
    print("AT-SPI find, check and read confirmed in GTK")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("library", type=Path)
    parser.add_argument("--xvfb", action="store_true")
    parser.add_argument("--dual", action="store_true", help="split a private 1600x900 Xvfb desktop")
    parser.add_argument("--rust", type=Path, help="run the rust_capture release example for comparison")
    args = parser.parse_args()
    if args.dual and not args.xvfb:
        parser.error("--dual requires --xvfb")
    if args.xvfb and (os.name == "nt" or not re.fullmatch(r":\d+", os.environ.get("DISPLAY", ""))):
        parser.error("use --xvfb only on a disposable local X11 desktop")
    with tempfile.TemporaryDirectory() as directory:
        host = Path(directory)
        env = dict(os.environ, PATH="", TEMP=directory, TMP=directory, TMPDIR=directory)
        env.pop("CYBERHAND_SESSION", None)
        native(host, args.library.resolve(), env)
        targets = {}
        if args.dual:
            import displays
            bounds, marker, _, _ = displays.xvfb()
            for i, (x, y, _, _) in enumerate(bounds):
                marker(x, y, not i)
                targets[x, y] = 0 if i else 255
        if args.rust:
            subprocess.run([args.rust.resolve(), host / "rust-state"], cwd=host, env=env,
                           check=True, timeout=240)
    # Windows locks a mapped DLL. Use the original path after the
    # independent hosts exit, never an image copied into a test folder.
    lib = load(args.library)
    os.environ.pop("CYBERHAND_SESSION", None)
    with tempfile.TemporaryDirectory() as directory:
        exercise(lib, Path(directory), targets)
        if args.xvfb:
            interrupt(lib, Path(directory))
            accessible(lib, Path(directory))


if __name__ == "__main__":
    main()
