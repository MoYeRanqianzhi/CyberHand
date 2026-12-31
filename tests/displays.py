"""Check real JPEG pixels and physical pointer positions on two outputs.

On Windows use an idle desktop. Only the pointer moves, without clicking or
activating a window. On Linux pass --xvfb on a disposable 1600x900 X server.
Pillow decodes the returned JPEG independently of the desktop backend.
"""
import base64
from concurrent.futures import ThreadPoolExecutor
import ctypes as c
from http.server import BaseHTTPRequestHandler, HTTPServer
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time

from PIL import Image
from resident import connection, environment, flags, invoke, service
from title_peer import serve_title

ptr, number, xid = c.c_void_p, c.c_int, c.c_ulong


def bind(lib, name, result, *args):
    f = getattr(lib, name)
    f.argtypes, f.restype = args, result
    return f


def windows():
    import ctypes.wintypes as w
    u = c.windll.user32
    assert u.SetThreadDpiAwarenessContext(ptr(-4))
    bounds = []

    @c.WINFUNCTYPE(w.BOOL, ptr, ptr, c.POINTER(w.RECT), w.LPARAM)
    def collect(_monitor, _dc, area, _data):
        r = area.contents
        bounds.append((r.left, r.top, r.right-r.left, r.bottom-r.top))
        return True

    assert u.EnumDisplayMonitors(None, None, collect, 0)
    bounds.sort(key=lambda r: r[:2] != (0, 0))
    assert len(bounds) >= 2, "attach a second display"
    create = bind(u, "CreateWindowExW", ptr, w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD,
                  number, number, number, number, ptr, ptr, ptr, ptr)
    foreground = u.GetForegroundWindow()

    def marker(x, y, white):
        # SS_WHITERECT and SS_BLACKRECT render solid targets at the same
        # local coordinates on each display. Never bring the fixture to focus.
        hwnd = create(0x08000088, "STATIC", "", 0x80000006 if white else 0x80000004,
                      x, y, 64, 64, None, None, None, None)
        assert hwnd
        u.ShowWindow(ptr(hwnd), 4)
        u.UpdateWindow(ptr(hwnd))
        assert u.GetForegroundWindow() == foreground

    def point():
        p = w.POINT()
        assert u.GetCursorPos(c.byref(p))
        return p.x, p.y

    def idle():
        # Never start a sequence of real moves while the user is active.
        last = (w.DWORD * 2)(8, 0)
        assert u.GetLastInputInfo(c.byref(last))
        age = (c.windll.kernel32.GetTickCount() - last[1]) & 0xffffffff
        assert age > 2000 and u.GetForegroundWindow() == foreground, "desktop in use"

    return bounds, marker, point, idle


def xvfb(warm_cursor=None):
    assert "--xvfb" in sys.argv[2:], "only configure a disposable Xvfb server"
    x = c.CDLL("libX11.so.6")
    rr = c.CDLL("libXrandr.so.2")
    display = bind(x, "XOpenDisplay", ptr, c.c_char_p)(None)
    assert display
    root = bind(x, "XDefaultRootWindow", xid, ptr)(display)
    assert [bind(x, "XDisplay"+axis, number, ptr, number)(display, 0)
            for axis in ("Width", "Height")] == [1600, 900]

    class Monitor(c.Structure):
        _fields_ = [("name", xid), ("primary", number), ("automatic", number),
                    ("noutput", number), ("x", number), ("y", number), ("width", number),
                    ("height", number), ("mwidth", number), ("mheight", number),
                    ("outputs", c.POINTER(xid))]

    count = number()
    original = bind(rr, "XRRGetMonitors", c.POINTER(Monitor), ptr, xid, number,
                    c.POINTER(number))(display, root, 1, c.byref(count))
    atom = bind(x, "XInternAtom", xid, ptr, c.c_char_p, number)
    assert count.value == 1 and original[0].noutput == 1
    assert original[0].name == atom(display, b"screen", 1), "expected Xvfb output"
    if warm_cursor:
        # Keep a visible cursor at a spot that will become the right edge of
        # the left display. RandR can split the root without resizing it.
        assert warm_cursor("--cursor-detail", "name", "move", "866", "236")["status"] == "ok"
        assert warm_cursor("pointer")["display"] == "screen"
        assert len(warm_cursor("list-displays")["data"]["displays"]) == 1
    # Deliberately place the primary away from (0,0). The two uncovered
    # bands on the right are inside the root and outside every monitor.
    bounds = [(900, 40, 700, 600), (0, 0, 900, 900)]
    set_monitor = bind(rr, "XRRSetMonitor", None, ptr, xid, c.POINTER(Monitor))
    for i in (1, 0):
        name = atom(display, (b"right", b"left")[i], 0)
        m = Monitor(name, i == 0, 0, i, *bounds[i], 240, 180,
                    original[0].outputs if i else None)
        set_monitor(display, root, c.byref(m))
    sync = bind(x, "XSync", number, ptr, number)
    sync(display, 0)
    create = bind(x, "XCreateSimpleWindow", xid, ptr, xid, number, number,
                  c.c_uint, c.c_uint, c.c_uint, xid, xid)
    show = bind(x, "XMapRaised", number, ptr, xid)
    query = bind(x, "XQueryPointer", number, ptr, xid, ptr, ptr, ptr, ptr, ptr, ptr, ptr)

    def marker(x, y, white):
        w = create(display, root, x, y, 64, 64, 0, 0, 0xffffff if white else 0)
        show(display, w)
        sync(display, 0)

    def point():
        child, parent, a, b, dx, dy, mask = xid(), xid(), number(), number(), number(), number(), number()
        assert query(display, root, *map(c.byref, (parent, child, a, b, dx, dy, mask)))
        return a.value, b.value

    if warm_cursor:
        # Reuse the same observation socket after a silent layout change.
        # The point did not move but now belongs to a narrower output.
        found = warm_cursor("pointer")
        assert found["data"]["at"] == [866, 236] and found["display"] == "left"
        assert found["width"] == 900 and found["height"] == 900
        assert {d["id"] for d in warm_cursor("list-displays")["data"]["displays"]} == {"left", "right"}
        # Two white patches make the label's side visible independently of
        # the renderer. Sample just inside the rounded black ends, away from
        # the text and the arrow. A stale layout paints on the right patch.
        marker(800, 242, True)
        marker(884, 242, True)
        read = bind(x, "XGetImage", ptr, ptr, xid, number, number, c.c_uint, c.c_uint, xid, number)
        pixel = bind(x, "XGetPixel", xid, ptr, number, number)
        release = bind(x, "XDestroyImage", number, ptr)
        with ThreadPoolExecutor(max_workers=1) as worker:
            request = worker.submit(warm_cursor, "--cursor-detail", "name", "wait", "350")
            sides = None
            while not request.done():
                frame = read(display, root, 855, 263, 33, 1, 0xffffff, 2)
                assert frame
                try:
                    sides = (pixel(frame, 0, 0), pixel(frame, 32, 0))
                finally:
                    release(frame)
                if 0 in sides:
                    break
                time.sleep(.005)
            result = request.result(timeout=5)
            assert result["status"] == "ok", result
            assert sides == (0, 0xffffff), ("label did not turn inward", sides)

        # An existing pointer alternates between a one-line label and
        # an action summary. Check both rows after repaint, and after
        # capture has temporarily removed the pointer from the root.
        for detail, action, rows in [
            ("summary", ("wait", "0"), (0, 0)),
            ("summary", ("wait", "0"), (0, 0)),
            ("pointer", ("wait", "0"), (0xffffff, 0xffffff)),
            ("name", ("wait", "0"), (0, 0xffffff)),
            ("summary", ("screenshot", "--region", "800", "242", "64", "64"), (0, 0)),
            ("name", ("screenshot", "--region", "800", "242", "64", "64"), (0, 0xffffff)),
        ]:
            reply = warm_cursor("--session", result["session"], "--cursor-detail", detail, *action)
            assert reply["status"] == "ok" and reply["cursor"], reply
            frame = read(display, root, 855, 263, 1, 18, 0xffffff, 2)
            assert frame
            try:
                actual = (pixel(frame, 0, 0), pixel(frame, 0, 17))
                assert actual == rows, (detail, action, actual, rows)
            finally:
                release(frame)

    return bounds, marker, point, lambda: None


def check_region(send, display, white, local):
    # Alternate two same-sized captures on opposite patches. Reusing the
    # previous origin or cropping the wrong monitor inverts the colors.
    x, y = display["origin"]
    for cx, light in [(128, white), (192, not white)]:
        origin = [x + cx - 15, y + 136]
        scope = ("--display", display["id"]) if local else ()
        at = [cx - 15, 136] if local else origin
        result = send(*scope, "--no-cursor", "screenshot", "--base64",
                      "--region", *map(str, at), "31", "17")
        assert result["status"] == "ok" and result["display"] == display["id"], result.get("error")
        assert result["origin"] == origin and (result["width"], result["height"]) == (31, 17)
        assert "path" not in result
        with Image.open(io.BytesIO(base64.b64decode(result["jpeg_base64"], validate=True))) as img:
            assert img.size == (31, 17)
            for p in [(0, 0), (15, 8), (30, 16)]:
                assert_marker(img.getpixel(p), light)


def assert_marker(rgb, light):
    color = 0xffffff if light else 0
    if os.name == "nt":
        # STATIC rectangles use the current system highlight and dark
        # shadow. The latter is often gray even on a light theme.
        color = c.windll.user32.GetSysColor(20 if light else 21)
    expected = color.to_bytes(4, "little")[:3]
    assert all(abs(a-b) < 10 for a, b in zip(rgb, expected)), (rgb, expected)


def check_frame(result, display, white):
    assert result["status"] == "ok" and result["display"] == display["id"]
    for field in ("origin", "width", "height"):
        assert result[field] == display[field], (field, result[field], display[field])
    with Image.open(io.BytesIO(base64.b64decode(result["jpeg_base64"], validate=True))) as img:
        assert img.size == (display["width"], display["height"])
        # Opposite black/white patterns distinguish a wrong origin even on
        # identical monitors. Never print or persist unrelated desktop pixels.
        values = [img.getpixel((x, 144)) for x in (128, 192)]
        for rgb, light in zip(values, (white, not white)):
            assert_marker(rgb, light)
        print(display["id"], img.size, display["origin"], values, flush=True)


class LocalModel(BaseHTTPRequestHandler):
    """Keep observations on loopback and issue only predetermined actions."""

    def log_message(self, *args):
        pass

    def do_POST(self):
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if serve_title(self, payload):
            return
        url = payload["messages"][-1]["content"][0]["image_url"]["url"]
        self.server.image = url.split(",", 1)[1]
        done = {"type": "handoff", "completed": True, "text": "ok"}
        message = json.dumps(self.server.action) + "\n" + json.dumps(done)
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps({"choices": [{"message": {"content": message}}]}).encode())


def check_model(binary, env, primary, secondary, point):
    with HTTPServer(("127.0.0.1", 0), LocalModel) as server:
        model = {"model": "test", "image_url": f"http://127.0.0.1:{server.server_port}/chat"}
        profile = Path(env["CYBERHAND_HOME"]) / "config.json"
        profile.write_text(json.dumps({"default": "test", "models": {"test": model}}))
        thread = threading.Thread(target=server.serve_forever, args=(.02,), daemon=True)
        thread.start()

        def run(action, display, error=None):
            server.image, server.action = None, action
            args = [] if display is primary else ["--display", display["id"]]
            p = subprocess.run([binary, "exec", "--no-cursor", "--vision", "single", *args, "inspect"],
                               env=dict(env, no_proxy="*", NO_PROXY="*"), capture_output=True,
                               timeout=15, creationflags=flags)
            result = json.loads(p.stdout)
            assert (p.returncode != 0) == bool(error), result
            assert result["frames"] == 1 and result["actions"] == (0 if error else 1), result
            if error:
                assert error in result["error"], result
            else:
                assert result["status"] == "done", result
            check_frame(dict(result, status="ok", jpeg_base64=server.image), display, display is primary)

        try:
            start = point()
            # On X11 the implicit primary is offset. On Windows the default
            # desktop can contain a real pixel outside the observed image.
            run({"type": "move", "at": [primary["width"], 144]}, primary, "outside display")
            assert point() == start
            if os.name != "nt":
                run({"type": "scroll", "dy": 1}, primary, "before scrolling")
                assert point() == start
            for display in (primary, secondary):
                run({"type": "move", "at": [128, 144]}, display)
                x, y = display["origin"]
                assert point() == (x+128, y+144)
        finally:
            server.shutdown()
            thread.join()


def check_drop(send, task):
    """Drag a tile across the live RandR seam and inspect both displays."""
    import tkinter as tk
    window = tk.Tk()
    window.overrideredirect(True)
    window.geometry("240x80+780+200")
    canvas = tk.Canvas(window, bg="white", highlightthickness=0)
    canvas.pack(fill="both", expand=True)
    tile = canvas.create_rectangle(54, 24, 86, 56, fill="black", outline="")
    events = []

    def drag(event):
        events.append((event.type, event.x_root, event.y_root))
        canvas.coords(tile, event.x - 16, event.y - 16, event.x + 16, event.y + 16)

    # Bind to the tile itself. A missed press must not move the item, even
    # if the pointer subsequently reaches the expected destination.
    for name in ("<ButtonPress-1>", "<B1-Motion>", "<ButtonRelease-1>"):
        canvas.tag_bind(tile, name, drag)
    window.update()
    assert (canvas.winfo_rootx(), canvas.winfo_rooty()) == (780, 200)

    def inspect(x, output, white):
        result = send("--session", task, "--no-cursor", "screenshot", "--base64",
                      "--region", str(x - 8), "232", "16", "16")
        assert result["session"] == task and result["display"] == output
        with Image.open(io.BytesIO(base64.b64decode(result["jpeg_base64"], validate=True))) as img:
            assert_marker(img.getpixel((8, 8)), white)

    try:
        inspect(850, "left", False)
        inspect(950, "right", True)
        with ThreadPoolExecutor(max_workers=1) as pool:
            request = pool.submit(send, "--session", task, "drag", "850", "240", "950", "240")
            deadline = time.monotonic() + 5
            while not request.done():
                assert time.monotonic() < deadline, "cross-display drag stalled"
                window.update()
                time.sleep(.002)
            assert request.result()["status"] == "ok"
        window.update()
        assert events[0] == (tk.EventType.ButtonPress, 850, 240), events
        assert events[-1] == (tk.EventType.ButtonRelease, 950, 240), events
        motion = [x for kind, x, y in events if kind == tk.EventType.Motion and y == 240]
        assert min(motion) < 900 <= max(motion), events
        inspect(850, "left", True)
        inspect(950, "right", False)
        print("Cross-display drop verified by application events and JPEG pixels.", flush=True)
    finally:
        window.destroy()


def exercise(binary, env):
    if os.name == "nt":
        bounds, marker, point, idle = windows()
    else:
        with service(binary, env), connection(binary, env) as send:
            bounds, marker, point, idle = xvfb(send)
    listing = invoke(binary, env, "list-displays")
    assert "session" not in listing and not listing["cursor"]
    outputs = listing["data"]["displays"]
    by_rect = {(*d["origin"], d["width"], d["height"]): d for d in outputs}
    assert sorted(by_rect) == sorted(bounds), (outputs, bounds)
    primary, secondary = [by_rect[r] for r in bounds[:2]]
    assert primary["primary"] and not secondary["primary"]
    for i, (x, y, _, _) in enumerate(bounds[:2]):
        marker(x+96, y+112, i == 0)
        marker(x+160, y+112, i != 0)
    time.sleep(.2)
    select = ("--display", secondary["id"])
    capture = ("--no-cursor", "screenshot", "--base64")
    check_region(lambda *args: invoke(binary, env, *args), secondary, False, False)
    shot = invoke(binary, env, *select, *capture)
    check_frame(shot, secondary, False)
    task = shot["session"]
    invoke(binary, env, "list-displays")
    observed = invoke(binary, env, "pointer")
    assert "session" not in observed and not observed["cursor"]
    assert tuple(observed["data"]["at"]) == point()
    with service(binary, env), connection(binary, env) as send:
        assert send("list-displays")["data"] == listing["data"]
        resumed = send("--continue", *select, *capture)
        assert resumed["session"] == task
        check_frame(resumed, secondary, False)
        check_frame(send("--session", task, *capture), primary, True)
        for display in (primary, secondary):
            for local in (True, False):
                check_region(send, display, display is primary, local)
        # Invalid requests must never save or return a partial image.
        for bounds_arg in [(0, 0, 0, 1), (-1, 0, 2, 2), (0, 0, 1, 2147483647),
                           (secondary["width"] - 1, 1, 2, 1)]:
            bad = send(*select, *capture, "--region", *map(str, bounds_arg))
            assert bad["status"] == "error" and "jpeg_base64" not in bad and "path" not in bad
        check_frame(send("--session", task, *capture), primary, True)
        assert "unknown display" in send("--display", "missing-output", "wait", "0")["error"]
        for x, y in [(-1, 0), (secondary["width"], 0), (0, secondary["height"])]:
            assert "outside display" in send(*select, "move", str(x), str(y))["error"]
        idle()
        saved = point()
        previous = saved
        try:
            # Stop if a human moves between requests as well as during one.
            for display, args in [(secondary, select), (primary, ("--display", primary["id"])),
                                  (secondary, ())]:
                assert point() == previous, "user moved the pointer"
                x, y = display["origin"]
                target = (x+128, y+144)
                coords = (128, 144) if args else target
                move = send(*args, "move", *map(str, coords))
                assert move["status"] == "ok", move
                previous = target
                assert point() == target, (display, target, point())
                # Compare against a separate OS query, including a nonzero
                # primary origin. A read must not move or clamp the pointer.
                for scope, expected in [((), target), (("--display", display["id"]), (128, 144))]:
                    observed = send(*scope, "pointer")
                    assert "session" not in observed and not observed["cursor"]
                    assert tuple(observed["data"]["at"]) == expected, observed
                    assert observed["display"] == display["id"]
                    for key in ("origin", "width", "height"):
                        assert observed[key] == display[key]
                other = primary if display == secondary else secondary
                assert "outside" in send("--display", other["id"], "pointer")["error"]
                assert point() == target
                print("move", coords, "->", target, flush=True)
            assert "before scrolling" in send("--display", primary["id"], "scroll", "0", "1")["error"]
            assert point() == previous
            # The independent model client needs the same physical device.
            assert send("--no-cursor", "wait", "0")["status"] == "ok"
            check_model(binary, env, primary, secondary, point)
            assert point() == previous
            if os.name != "nt":
                # Actual button events stay on the isolated server. Reject
                # paths through a gap before moving to their starting pixel.
                assert "outside display" in send("move", "1250", "780")["error"]
                assert "gap" in send("drag", "880", "800", "1200", "620")["error"]
                assert point() == previous
                check_drop(send, task)
                previous = (950, 240)
                assert point() == previous
        finally:
            if point() == previous and previous != saved:
                assert send("--no-cursor", "move", *map(str, saved))["status"] == "ok"
                assert point() == saved


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="cyberhand-displays-") as home:
        exercise(str(Path(sys.argv[1]).resolve()), environment(home))
