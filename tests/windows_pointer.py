"""Verify actual WM_POINTER input on an idle, interactive Windows desktop.

Only CyberHand sends input. A disposable native window opts into the same
mouse-as-pointer stream used by drawing apps. Legacy WM_MOUSEMOVE alone
would let a cursor warp pass a test even if the canvas lost every corner.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import ctypes as c
import ctypes.wintypes as w
from pathlib import Path
import tempfile
import time

from displays import bind, ptr, windows
from resident import connection, environment, invoke, service


UPDATE, DOWN, UP = 0x245, 0x246, 0x247


def exercise(binary, secondary):
    user = c.windll.user32
    assert user.SetProcessDpiAwarenessContext(ptr(-4))
    assert user.EnableMouseInPointer(True)
    foreground = bind(user, "GetForegroundWindow", ptr)
    original = foreground()
    last = (w.DWORD * 2)(8, 0)
    assert user.GetLastInputInfo(c.byref(last))
    assert (c.windll.kernel32.GetTickCount() - last[1]) % 2**32 > 2000, "desktop in use"

    # Start low on the primary so thread DPI virtualization would move the
    # hit test off the desktop. A secondary above the primary also exercises
    # signed WM_POINTER coordinates and display-local input in one gesture.
    area = w.RECT()
    assert user.SystemParametersInfoW(48, 0, c.byref(area), 0)
    ox, oy = (0, 0)
    left, top = (area.left + area.right) // 2 - 180, area.bottom - 308
    if secondary:
        bounds, _, _, _ = windows()
        ox, oy = bounds[1][:2]
        left, top = ox + 80, oy + 40
    create = bind(user, "CreateWindowExW", ptr, w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD,
                  c.c_int, c.c_int, c.c_int, c.c_int, ptr, ptr, ptr, ptr)
    hit = bind(user, "WindowFromPoint", ptr, w.POINT)
    # WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW and SS_NOTIFY
    # keep the real foreground app unchanged and make the static hit-testable.
    def surface():
        handle = create(0x08000088, "STATIC", "CyberHand pointer test", 0x80000106,
                        left, top, 360, 290, None, None, None, None)
        assert handle
        user.ShowWindow(ptr(handle), 4)
        user.UpdateWindow(ptr(handle))
        return handle

    hwnd = surface()
    path = [(left + x, top + y) for x, y in
            [(31, 21), (315, 242), (187, 27), (41, 231), (31, 21)]]

    def check(send, mode, cursor, action, points, *options, close_source=False):
        assert foreground() == original, "foreground changed"
        assert all(hit(w.POINT(*p)) == hwnd for p in points), "test window covered"
        # A wrong hit test can also return a valid but unrelated HWND. Close
        # a second test surface during the initial hold to verify the exact
        # source was tracked. The original surface catches the release.
        target = surface() if close_source else hwnd
        assert hit(w.POINT(*points[0])) == target
        args = [] if cursor else ["--no-cursor"]
        coords = [str(v - origin) for p in points for v, origin in zip(p, (ox, oy))]
        pending = worker.submit(send, *args, *select, action, *options, *coords)
        events = []
        msg = w.MSG()
        deadline = time.monotonic() + 10
        while True:
            # Pump on the owning thread while the CLI runs, just like a real
            # app. The low and high words are signed physical desktop pixels.
            while user.PeekMessageW(c.byref(msg), None, 0, 0, 1):
                if msg.hWnd == target and msg.message in (DOWN, UPDATE, UP):
                    p = c.c_short(msg.lParam).value, c.c_short(msg.lParam >> 16).value
                    events.append((msg.message, p))
                user.DispatchMessageW(c.byref(msg))
                if close_source and msg.hWnd == target and msg.message == DOWN:
                    assert user.DestroyWindow(ptr(target))
            if pending.done():
                result = pending.result()
                if close_source:
                    assert result["status"] == "error" and "drag source window closed" in result["error"], result
                    assert (DOWN, points[0]) in events and not user.GetAsyncKeyState(1) & 0x8000
                    at = w.POINT()
                    assert user.GetCursorPos(c.byref(at)) and (at.x, at.y) == points[0]
                    return
                assert result["status"] == "ok" and result["cursor"] == cursor, result
                if any(k == UP for k, _ in events):
                    break
            assert time.monotonic() < deadline, (action, events)
            time.sleep(.001)
        assert result["execution"] == ("once" if mode == "once" else "daemon")
        assert [(k, p) for k, p in events if k != UPDATE] == [(DOWN, points[0]), (UP, points[-1])], events
        held = events[events.index((DOWN, points[0])) + 1:events.index((UP, points[-1]))]
        # Ignore hover before the press. A closed stroke must return to the
        # starting pixel while held, without splitting into multiple drags.
        actual = iter(p for k, p in held if k == UPDATE)
        assert all(p in actual for p in points[1:]), (action, points, held)
        assert action != "drag" or len(held) > 1, held
        assert foreground() == original

    try:
        with tempfile.TemporaryDirectory() as home, ThreadPoolExecutor(max_workers=1) as worker:
            env = environment(home)

            def launch(*args):
                return invoke(binary, env, *args)

            select = []
            if secondary:
                outputs = launch("list-displays")["data"]["displays"]
                display = next(d for d in outputs if d["origin"] == [ox, oy])
                select = ["--display", display["id"]]

            def suite(send, mode):
                for cursor in (True, False):
                    check(send, mode, cursor, "stroke", path, "--duration-ms", "384")
                    check(send, mode, cursor, "drag", path[1:3])
                    check(send, mode, cursor, "click", path[3:4])
                print(mode, "closed stroke, drag and click verified with and without cursor", flush=True)

            suite(launch, "once")
            with service(binary, env), connection(binary, env) as send:
                suite(launch, "daemon")
                suite(send, "connect")
                check(send, "connect", True, "stroke", [path[0], path[0], path[1]],
                      "--duration-ms", "1000", close_source=True)
                print("closing the drag source stopped motion and released the button")
    finally:
        user.DestroyWindow(ptr(hwnd))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--interactive", action="store_true", required=True)
    parser.add_argument("--secondary", action="store_true")
    args = parser.parse_args()
    if not __debug__:
        parser.error("the focus and hit-test guards require Python assertions")
    exercise(str(args.binary.resolve()), args.secondary)
