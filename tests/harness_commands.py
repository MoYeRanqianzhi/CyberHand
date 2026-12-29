"""Measure real Harness windows on a private Windows desktop.

Only the disposable editor receives synthetic window messages. This test
never switches the interactive desktop, changes clipboard contents, moves
the pointer or injects system keyboard input. Requires Python and psutil.
"""
import argparse
from contextlib import contextmanager
import ctypes as c
from ctypes import wintypes as w
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile
import time
import uuid

from benchmark import log, resources

if os.name != "nt":
    raise SystemExit("Run this window benchmark on Windows")

import psutil


def api(library, name, result, *args):
    call = getattr(library, name)
    call.restype = result
    call.argtypes = args
    return call


user = c.WinDLL("user32", use_last_error=True)
kernel = c.WinDLL("kernel32", use_last_error=True)
create = api(user, "CreateDesktopW", w.HANDLE, w.LPCWSTR, w.LPCWSTR, c.c_void_p,
             w.DWORD, w.DWORD, c.c_void_p)
current = api(user, "GetThreadDesktop", w.HANDLE, w.DWORD)
thread = api(kernel, "GetCurrentThreadId", w.DWORD)
select = api(user, "SetThreadDesktop", w.BOOL, w.HANDLE)
close = api(user, "CloseDesktop", w.BOOL, w.HANDLE)
awareness = api(user, "SetThreadDpiAwarenessContext", w.HANDLE, w.HANDLE)
find = api(user, "FindWindowW", w.HWND, w.LPCWSTR, w.LPCWSTR)
owner = api(user, "GetWindowThreadProcessId", w.DWORD, w.HWND, c.POINTER(w.DWORD))
visible = api(user, "IsWindowVisible", w.BOOL, w.HWND)
geometry = api(user, "GetWindowRect", w.BOOL, w.HWND, c.POINTER(w.RECT))
post = api(user, "PostMessageW", w.BOOL, w.HWND, w.UINT, w.WPARAM, w.LPARAM)
dpi = api(user, "GetDpiForWindow", w.UINT, w.HWND)
scan = api(user, "MapVirtualKeyW", w.UINT, w.UINT, w.UINT)
release = api(kernel, "CloseHandle", w.BOOL, w.HANDLE)


class StartupInfo(c.Structure):
    # Python's subprocess.STARTUPINFO does not expose lpDesktop. Name the
    # desktop explicitly instead of letting the GUI inherit a default.
    _fields_ = [("cb", w.DWORD), ("reserved", w.LPWSTR), ("desktop", w.LPWSTR),
                ("title", w.LPWSTR), ("position_size_attributes_flags", w.DWORD * 8),
                ("show", w.WORD), ("count", w.WORD), ("ptr", c.c_void_p),
                ("handles", w.HANDLE * 3)]


class ProcessInfo(c.Structure):
    _fields_ = [("process", w.HANDLE), ("thread", w.HANDLE), ("pid", w.DWORD), ("tid", w.DWORD)]


launch = api(kernel, "CreateProcessW", w.BOOL, w.LPCWSTR, w.LPWSTR, c.c_void_p, c.c_void_p,
             w.BOOL, w.DWORD, c.c_void_p, w.LPCWSTR, c.POINTER(StartupInfo), c.POINTER(ProcessInfo))


def check(value):
    if not value:
        raise c.WinError(c.get_last_error())
    return value


@contextmanager
def desktop():
    name = "HarnessCommands" + uuid.uuid4().hex
    previous = check(current(thread()))
    context = check(awareness(-4))  # per-monitor v2, geometry in physical pixels
    handle = check(create(name, None, None, 0, 0x1ff, None))
    try:
        check(select(handle))
        yield name
    finally:
        check(select(previous))
        check(close(handle))
        check(awareness(context))


def window(pid, title):
    hwnd = find(None, "CyberHand " + title)
    actual = w.DWORD()
    if hwnd and visible(hwnd) and owner(hwnd, c.byref(actual)) and actual.value == pid:
        bounds = w.RECT()
        if geometry(hwnd, c.byref(bounds)):
            return hwnd, bounds.right - bounds.left, bounds.bottom - bounds.top
    return None


def wait(proc, observe, description, timeout=10):
    end = time.perf_counter() + timeout
    while time.perf_counter() < end:
        if result := observe():
            return result
        if not proc.is_running():
            raise RuntimeError(f"Harness exited during {description}")
        time.sleep(0.0004)
    raise TimeoutError(f"{description}, observed {window(proc.pid, 'commands')}")


@contextmanager
def editor(app, name):
    with tempfile.TemporaryDirectory(prefix="cyberhand-commands-") as home:
        root = Path(home)
        (root / "AppData" / "Local").mkdir(parents=True)
        models = {"providers": {"local": {"base_url": "http://127.0.0.1:9/v1",
                                          "models": [{"id": "test"}]}}}
        (root / "models.json").write_text(json.dumps(models))
        (root / "config.json").write_text('{"agent":{"model":"local/test","shell":false}}')
        settings = root / "app.json"
        settings.write_text("{}")
        env = dict(os.environ, CYBERHAND_HOME=home, USERPROFILE=home, HOME=home,
                   TEMP=home, TMP=home, PATH="")
        pairs = sorted(env.items(), key=lambda it: it[0].upper())
        block = c.create_unicode_buffer("\0".join(f"{k}={v}" for k, v in pairs) + "\0")
        start = StartupInfo(cb=c.sizeof(StartupInfo), desktop=name)
        info = ProcessInfo()
        args = c.create_unicode_buffer(subprocess.list2cmdline([app]))
        begin = time.perf_counter_ns()
        check(launch(str(app), args, None, None, False, subprocess.CREATE_NO_WINDOW | 0x400,
                     block, home, c.byref(start), c.byref(info)))
        try:
            proc = psutil.Process(info.pid)
            try:
                hwnd, width, height = wait(proc, lambda: window(proc.pid, "Harness"), "launch", 45)
                ms = elapsed(begin)
                yield proc, hwnd, settings, ms, (width, height)
            finally:
                if proc.is_running():
                    proc.terminate()
                    proc.wait(timeout=10)
        finally:
            check(release(info.thread))
            check(release(info.process))


def elapsed(start):
    return (time.perf_counter_ns() - start) / 1e6


def summary(times):
    ordered = sorted(times)
    return dict(n=len(times), p50_ms=round(ordered[math.ceil(len(times) * .5) - 1], 3),
                p95_ms=round(ordered[math.ceil(len(times) * .95) - 1], 3),
                max_ms=round(ordered[-1], 3))


def sample(proc):
    return dict(**resources(proc.pid), private_mib=round(proc.memory_info().private / 2**20, 2))


def idle(proc, seconds):
    before = sample(proc)
    time.sleep(seconds)
    after = sample(proc)
    return dict(seconds=seconds, cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3),
                before=before, after=after)


def exercise(proc, hwnd, settings, samples, seconds, strict, soak=0):
    scale = check(dpi(hwnd)) / 96

    def key(token):
        if window(proc.pid, "Harness")[0] != hwnd:
            raise RuntimeError("editor identity changed")
        # Target WM_KEYDOWN only. TranslateMessage supplies the actual
        # character from the keyboard layout. No synthetic WM_CHAR copy.
        code = {"/": 191, "enter": 13, "esc": 27, "back": 8, "tab": 9}.get(token)
        code = code or ord(token.upper())
        check(post(hwnd, 0x100, code, (scan(code, 0) << 16) | 1))

    def panel():
        return window(proc.pid, "commands")

    def step(token, expected):
        missing = False

        def observe():
            nonlocal missing
            found = panel()
            if not found:
                missing = True
                return expected == 0
            if abs(found[2] / scale - expected) < 0.85:
                return found
            return None

        start = time.perf_counter_ns()
        key(token)
        result = wait(proc, observe, f"{token} to {expected} DIPs")
        return elapsed(start), result, missing

    def confirm(previous):
        # Wait for the notice before opening app.json. An open CRT file
        # handle could deny an atomic rename on Windows.
        ms, notice, _ = step("enter", 54)
        new = uuid.UUID(json.loads(settings.read_text())["pinned_session"])
        assert new != previous
        time.sleep(.06)
        step("esc", 0)
        time.sleep(.06)
        return ms, new, notice[0]

    time.sleep(.3)
    assert not panel(), "unexpected startup notice"
    if not samples:
        # The preceding cold launches only measure first use. Running
        # the long edit loop once in the last process keeps cold and
        # repeated menu timings independent of one another.
        first_ms, _, _ = step("/", 432)
        step("esc", 0)
        return first_ms
    log(scale=scale, visible_idle=idle(proc, seconds))
    starts, filters, pins = [], [], []
    missing = changed = 0
    reused = notices = 0
    edits = [("n", 330), ("e", 160), ("w", 92), ("back", 160), ("w", 92)]
    last = None
    pinned = None
    begin = sample(proc)
    for _ in range(samples):
        ms, first, _ = step("/", 432)
        starts.append(ms)
        reused += first[0] == last
        # This fixed local catalog has eight, three and one matching
        # rows. Backspace expands the menu into its original allocation.
        for token, height in edits:
            time.sleep(.06)
            ms, found, gap = step(token, height)
            filters.append(ms)
            changed += found[0] != first[0]
            missing += gap
        # Submit as soon as the final geometry becomes observable. Posting
        # all keydowns together would put the OS-generated WM_CHAR messages
        # behind unrelated keys, a sequence unlike ordinary keyboard input.
        ms, pinned, last = confirm(pinned)
        notices += last == first[0]
        pins.append(ms)
    end = sample(proc)
    log(first_slash_ms=round(starts[0], 3), reopen=summary(starts[1:]) if samples > 1 else None,
        filter=summary(filters), enter_notice=summary(pins), changed_window=changed,
        missing_window=missing, reused_for_notice=notices, reused_for_reopen=reused,
        start=begin, end=end)
    if strict:
        assert not changed and not missing
    # FindWindow includes invisible targets. Check expiry even while
    # the editor itself is still alive, before testing a fresh open.
    wait(proc, lambda: not find(None, "CyberHand commands"), "retired window", 3)
    time.sleep(.1)
    ms, _, _ = step("/", 432)
    log(after_expiry_ms=round(ms, 3), resources=sample(proc))
    step("esc", 0)
    time.sleep(.06)
    # Type four keys in less than one animation interval. Never wait for
    # any intermediate geometry. An appended typo must revoke the action
    # synchronously, and Backspace must recover it without another open.
    # A geometry checkpoint before Enter respects TranslateMessage order.
    bursts = []
    for _ in range(samples):
        start = time.perf_counter_ns()
        for token in "/ne":
            key(token)
            time.sleep(.003)
        step("w", 92)
        bursts.append(elapsed(start))
        step("z", 54)
        key("enter")
        step("back", 92)
        assert uuid.UUID(json.loads(settings.read_text())["pinned_session"]) == pinned
        _, pinned, _ = confirm(pinned)
    log(rapid_new=summary(bursts), typo_recovered=len(bursts))
    # Observe a live editor after many more filter, confirm and dismiss
    # cycles. Checkpoint both sides of the short retention interval.
    # A constant cost while parked differs from handles or private bytes
    # accumulating after the native target is gone. Keep these longer
    # pauses outside the latency distributions above.
    for index in range(1, soak + 1):
        _, first, _ = step("/", 432)
        for token, height in edits:
            _, found, gap = step(token, height)
            if strict:
                assert not gap and found[0] == first[0], (index, token, first, found)
        _, pinned, _ = confirm(pinned)
        if index in (5, soak) or index % 100 == 0:
            after_dismiss = sample(proc)
            wait(proc, lambda: not find(None, "CyberHand commands"), "soak retirement", 3)
            time.sleep(.2)
            assert window(proc.pid, "Harness")[0] == hwnd
            log(soak_cycles=index, after_dismiss=after_dismiss, retired=sample(proc))
    key("esc")
    wait(proc, lambda: not window(proc.pid, "Harness"), "hide")
    time.sleep(.3)
    if proc.is_running():
        log(hidden_idle=idle(proc, seconds))
    return starts[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--cold", type=int, default=5)
    parser.add_argument("--samples", type=int, default=20)
    parser.add_argument("--soak", type=int, default=0,
                        help="extra confirmation cycles with resource checks after window retirement")
    parser.add_argument("--idle", type=float, default=5.)
    parser.add_argument("--expect-reuse", action="store_true")
    args = parser.parse_args()
    if (not __debug__ or not math.isfinite(args.idle) or args.soak < 0
            or min(args.cold, args.samples, args.idle) <= 0):
        parser.error("enable assertions, positive sample counts and idle duration, non-negative soak")
    app = args.app.resolve(strict=True)
    times, slashes = [], []
    with desktop() as name:
        for index in range(args.cold):
            with editor(app, name) as (proc, hwnd, settings, ms, size):
                times.append(ms)
                last = index + 1 == args.cold
                if last:
                    log(launch=summary(times), editor_size=size, dpi=dpi(hwnd))
                slashes.append(exercise(proc, hwnd, settings, args.samples if last else 0,
                                        args.idle, args.expect_reuse, args.soak))
    log(cold_slash=summary(slashes))


if __name__ == "__main__":
    main()
