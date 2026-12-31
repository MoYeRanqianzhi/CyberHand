"""Exercise the real CLI against a disposable Tk window on Windows or X11.

Use an idle interactive desktop or xvfb-run, with Tk and Pillow installed.
On Windows, --secondary puts the entire fixture on a second monitor.
Pass --output FILE to retain only a PNG crop of the disposable drawing pad.
The window checks delivered events, independent of CLI exit status.
"""
import base64
import ctypes
from http.server import BaseHTTPRequestHandler, HTTPServer
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import tkinter as tk
import traceback

from PIL import Image
from resident import cursor_presented, service
from title_peer import serve_title

if not __debug__:
    raise SystemExit("The focus and hit-test guards require Python assertions")

binary = str(Path(sys.argv[1]).resolve())
daemon = "--daemon" in sys.argv[2:]
origin = (0, 0)
if os.name == "nt":
    import ctypes.wintypes as wt
    ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))

    def assert_cursor_tip(where):
        # Read the actual window geometry in the same physical pixel space
        # as the test target. The presented overlay may trail one refresh.
        user = ctypes.windll.user32
        end = time.monotonic() + .15
        tip = None
        while time.monotonic() < end:
            overlay = user.FindWindowW("STATIC", "CyberHand cursor")
            rect = wt.RECT()
            if overlay and cursor_presented(overlay) and user.GetWindowRect(overlay, ctypes.byref(rect)):
                margin = round(8 * user.GetDpiForWindow(overlay) / 96)
                tip = (rect.left + margin, rect.top + margin)
                if tip == where:
                    return
            time.sleep(.004)
        raise AssertionError(("actual pointer", where, "rendered tip", tip))
window = tk.Tk()
window.title("CyberHand input test")
window.geometry("480x300+40+40")
window.attributes("-topmost", True)
if "--secondary" in sys.argv:
    assert os.name == "nt"
    from displays import windows
    # Independent Win32 enumeration keeps a wrong CLI origin observable.
    # SetWindowPos also handles negative physical origins, for which a Tk
    # geometry string would mean an offset from the opposite screen edge.
    bounds, _, _, _ = windows()
    origin = bounds[1][:2]
    window.update_idletasks()
    user = ctypes.windll.user32
    user.GetAncestor.restype = ctypes.c_void_p
    frame = user.GetAncestor(ctypes.c_void_p(window.winfo_id()), 2)
    assert frame and user.SetWindowPos(ctypes.c_void_p(frame), None, origin[0]+40, origin[1]+40,
                                       0, 0, 0x15)
field = tk.Entry(window, font=("Arial", 14))
field.place(x=20, y=20, width=430, height=50)
hover = []
field.bind("<Motion>", lambda e: hover.append((e.x_root, e.y_root)))
field.bind("<Button-1>", lambda e: hover.append(("down", e.x_root, e.y_root)))
pad = tk.Canvas(window, background="#376da0")
pad.place(x=20, y=100, width=430, height=150)
events = []
for sequence in ("<ButtonPress-1>", "<ButtonRelease-1>", "<B1-Motion>",
                 "<MouseWheel>", "<Button-5>", "<Return>"):
    window.bind(sequence, lambda event, name=sequence: events.append(name))
failures = []

class LocalModel(BaseHTTPRequestHandler):
    """Observe real JPEG requests and drive a handoff without a cloud model."""

    def log_message(self, *args):
        pass

    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        request = json.loads(data)
        if serve_title(self, request):
            return
        # The Messages API carries the same pixels in a base64 source.
        self.server.counts.append(data.count(b"image/jpeg"))
        scenario = self.server.scenario
        if scenario == "stop":
            self.interrupt(request)
            return
        if scenario != "resume":
            self.stream(request)
            return
        if len(self.server.counts) == 1:
            action = {"type": "screenshot"}
        elif len(self.server.counts) == 2:
            action = {"type": "handoff", "completed": False, "text": "Please verify the test entry"}
        elif b"Please verify the test entry" in data and b"direct" in data:
            action = {"type": "handoff", "completed": True, "text": "resumed"}
        else:
            action = {"type": "handoff", "completed": False, "text": "missing history"}
        response = {"choices": [{"message": {"content": json.dumps(action)}}]}
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(response).encode())

    def interrupt(self, request):
        """Keep the original stream open until the CLI cancels it. The
        second request must wait here without holding the desktop lease."""
        server = self.server
        server.requests.append(request)
        if len(server.requests) == 1:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            if server.case == "lines":
                # Two presses from the model itself must never look like
                # the user's shortcut. The wait forces a later monitor poll.
                actions = [{"type": "press", "key": "esc"}] * 2 + [{"type": "wait", "ms": 30}]
                # Interrupt a held key with an additional action already
                # buffered. Neither should survive into the report phase.
                actions += [{"type": "hold", "key": "f8", "duration_ms": 5000},
                            {"type": "wait", "ms": 5000}]
                lines = "".join(json.dumps(a) + "\n" for a in actions)
                chunk = {"choices": [{"delta": {"content": lines}}]}
                self.wfile.write(("data: " + json.dumps(chunk) + "\n\n").encode())
                self.wfile.flush()
            server.waiting.set()
            self.connection.settimeout(5)
            try:
                server.cancelled = self.connection.recv(1) == b""
            except ConnectionResetError:
                server.cancelled = True
            return
        server.reporting.set()
        assert server.released.wait(4)
        text = "Stopped by the user. No further actions."
        if server.case == "openai-responses":
            response = {"status": "completed", "output": [{"type": "message", "content": [
                {"type": "output_text", "text": text}]}]}
        elif server.case == "anthropic-messages":
            response = {"stop_reason": "end_turn", "content": [{"type": "text", "text": text}]}
        elif server.case == "tool":
            call = {"id": "late", "type": "function", "function": {"name": "computer",
                    "arguments": json.dumps({"actions": [{"type": "wait", "ms": 5000}]})}}
            response = {"choices": [{"message": {"tool_calls": [call]}}]}
        elif server.case == "failure":
            self.send_error(503)
            return
        else:
            response = {"choices": [{"message": {"content": text}}]}
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(response).encode())

    def stream(self, request):
        """Do not finish the event stream until the first action has landed."""
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def send(delta, reason=None):
            chunk = {"choices": [{"delta": delta, "finish_reason": reason}]}
            self.wfile.write(("data: " + json.dumps(chunk) + "\r\n\r\n").encode())
            self.wfile.flush()

        mode = self.server.scenario
        turn = len(self.server.counts)
        # Continuous capture may sample many frames during one decision.
        # Only the selected JPEG and this decision's status travel together.
        observation = request["messages"][-1]["content"]
        assert len(observation) == 1 + self.server.counts[-1]
        assert f"Turn: {turn}\n" in observation[-1]["text"]
        assert json.dumps(request).count("<runtime>") == 1
        names = {tool["function"]["name"] for tool in request["tools"]}
        assert {"glob", "grep", "handoff"} <= names and "search" not in names
        assert ("screenshot" in names) == (mode == "on-demand")
        if mode == "on-demand" and turn == 1:
            send({"tool_calls": [{"index": 0, "id": "capture1", "type": "function",
                                  "function": {"name": "screenshot", "arguments": "{"}}]})
            send({"tool_calls": [{"index": 0, "function": {"arguments": "}"}}]}, "tool_calls")
        elif turn == (2 if mode == "on-demand" else 1):
            if mode == "on-demand":
                assert request["messages"][-2]["tool_call_id"] == "capture1"
            send({"content": '{"type":"wa'})
            send({"content": 'it","ms":1}\n'})
            deadline = time.monotonic() + 4
            while time.monotonic() < deadline:
                if any('"role":"action"' in path.read_text(encoding="utf-8")
                       for path in self.server.root.glob("*.jsonl") if path not in self.server.before):
                    self.server.acted = True
                    break
                time.sleep(.01)
            if mode == "broken":
                send({"content": '{"type":"wait","ms":1}'})
                return
            # A desktop move shares its name with the note operation. Verify
            # the real pointer on the test canvas after the stream ends.
            if mode == "single":
                send({"content": json.dumps({"type": "move", "at": self.server.target})}, "stop")
            else:
                send({"content": '{"type":"wait","ms":2}'}, "stop")
        else:
            assert any("Already executed" in m.get("content", "") for m in request["messages"]
                       if isinstance(m.get("content"), str))
            send({"content": '{"type":"handoff","completed":true,"text":"ok"}'}, "stop")
        self.wfile.write(b"data: [DONE]\r\n\r\n")


def exercise():
    try:
        with tempfile.TemporaryDirectory() as store, ExitStack() as stack:
            # Route the platform temp lookup to a disposable directory so the
            # caller can check the exact layout without touching other tasks.
            env = dict(os.environ, CYBERHAND_HOME=store, TMPDIR=store, TMP=store, TEMP=store, PATH="")
            env.pop("CYBERHAND_SESSION", None)
            if daemon:
                stack.enter_context(service(binary, env))

            def call(*args, fail=False):
                p = subprocess.run([binary, *map(str, args)], env=env,
                                   creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
                                   capture_output=True, timeout=12)
                result = json.loads(p.stdout)
                assert (p.returncode != 0) == fail, (args, result, p.stderr)
                return result

            def use_computer(*args, fail=False):
                result = call("use", *args, fail=fail)
                if not fail:
                    assert result["execution"] == ("daemon" if daemon else "once"), result
                return result

            def active():
                # Never type if another window has taken focus.
                assert window.focus_displayof() is not None, "test lost focus"
                if os.name == "nt":
                    # Windows wraps a Tk toplevel in a separate native frame.
                    # Compare process IDs to cover the wrapper and its child.
                    user = ctypes.windll.user32
                    foreground = user.GetForegroundWindow()
                    pid = ctypes.c_ulong()
                    user.GetWindowThreadProcessId(foreground, ctypes.byref(pid))
                    assert pid.value == os.getpid(), "test process lost foreground"

            # A separate input source plays the user. Deliver real downs
            # and ups only to the disposable foreground window. Back-to-back
            # transitions can both fit between two keyboard-state samples.
            if os.name == "nt":
                def f8_down():
                    return bool(ctypes.windll.user32.GetAsyncKeyState(119) & 0x8000)

                def user_key(name, down):
                    code = {"esc": 27, "f8": 119, "f9": 120}[name]
                    ctypes.windll.user32.keybd_event(code, 0, 0 if down else 2, 0)
            else:
                from gestures import Keyboard
                keyboard = Keyboard()
                stack.callback(keyboard.close, keyboard.display)

                def f8_down():
                    return keyboard.code(keyboard.display, 0xffc5) in keyboard.held()

                def user_key(name, down):
                    sym = {"esc": 0xff1b, "f8": 0xffc5, "f9": 0xffc6}[name]
                    keyboard.user_key(keyboard.code(keyboard.display, sym), down)

            def tap(*names):
                active()
                for name in names:
                    user_key(name, True)
                    user_key(name, False)

            def assert_pointer(target):
                # Measure independently from the DPI-aware fixture. A large
                # control can receive a click even when scaling has shifted
                # both the CLI's input and its own pointer readback.
                actual = window.winfo_pointerxy()
                assert actual == target, ("target", target, "pointer", actual)

            select = ()
            if origin != (0, 0):
                screens = use_computer("list-displays")["data"]["displays"]
                selected = next(d for d in screens if tuple(d["origin"]) == origin)
                select = ("--display", selected["id"])
                assert origin[0] <= pad.winfo_rootx() < origin[0] + selected["width"]
                assert origin[1] <= pad.winfo_rooty() < origin[1] + selected["height"]
            shot = use_computer("screenshot")
            assert shot["cursor"] and shot["cursor_color"] == "#000000"
            if os.name == "nt":
                # Refuse to compare virtualized fixture coordinates against
                # a capture from another pixel space.
                metrics = ctypes.windll.user32.GetSystemMetrics
                assert (metrics(0), metrics(1)) == (shot["width"], shot["height"])
            assert not use_computer("--no-cursor", "wait", 1)["cursor"]
            assert "always black" in use_computer("--cursor-color", "#006655", "wait", 1, fail=True)["error"]
            profile = Path(store) / "config.json"
            profile.write_text(json.dumps({"cursor": {"required": True, "enabled": False}}))
            assert "required" in use_computer("--no-cursor", "wait", 1, fail=True)["error"]
            assert use_computer("--cursor-detail", "summary", "wait", 1)["cursor"]
            task = shot["session"]
            root = "cyberhand" if os.name == "nt" else f"cyberhand-{os.geteuid()}"
            folder = Path(store) / root / "screenshots" / task
            first = Path(shot["path"])
            assert first.is_absolute() and first.parent == folder and first.suffix == ".jpg"
            assert "jpeg_base64" not in shot
            data = first.read_bytes()
            assert data.startswith(b"\xff\xd8") and data.endswith(b"\xff\xd9")
            if os.name != "nt":
                assert first.stat().st_mode & 0o777 == 0o600
            second = Path(use_computer("--session", task, "screenshot")["path"])
            assert second.parent == folder and second != first and first.read_bytes() == data
            inline = use_computer("--session", task, "screenshot", "--base64")
            assert "path" not in inline and base64.b64decode(inline["jpeg_base64"], validate=True).startswith(b"\xff\xd8")
            assert set(folder.iterdir()) == {first, second}
            file = Path(store) / "saved shot.jpg"
            saved = use_computer("--session", task, "screenshot", "--output", file)
            assert Path(saved["path"]) == file
            original = file.read_bytes()
            use_computer("--session", task, "screenshot", file, fail=True)
            assert original == file.read_bytes()
            x, y = field.winfo_rootx() + 30, field.winfo_rooty() + 20
            hit = window.winfo_containing(x, y)
            if os.name == "nt":
                # A newly started background program may have no foreground
                # permission. Only click if the OS hit test finds our field.
                user = ctypes.windll.user32
                user.WindowFromPoint.argtypes = [wt.POINT]
                under = user.WindowFromPoint(wt.POINT(x, y))
                owner = ctypes.c_ulong()
                user.GetWindowThreadProcessId(under, ctypes.byref(owner))
                class_name = ctypes.create_unicode_buffer(128)
                user.GetClassNameW(under, class_name, len(class_name))
                assert owner.value == os.getpid(), ("test field is covered", class_name.value)
            assert hit == field, (x, y, window.geometry(), window.focus_get(), hit, field.winfo_viewable())
            # Check the coordinate mapping before the first button press.
            use_computer("--continue", "move", x+7, y+3)
            assert_pointer((x+7, y+3))
            # Observe real unpressed motion and the click independently of
            # the overlay. A renderer-only animation cannot pass this check.
            use_computer("--continue", "move", x+307, y)
            window.update_idletasks()
            hover.clear()
            assert use_computer("--continue", "--smooth", "click", x, y)["session"] == task
            window.update_idletasks()
            assert ("down", x, y) in hover, hover
            flight = [p[0] for p in hover[:hover.index(("down", x, y))] if x < p[0] < x+307]
            assert len(set(flight)) >= 3 and flight == sorted(flight, reverse=True), hover
            profile.write_text(json.dumps({"cursor": {"required": True, "smooth": True}}))
            hover.clear()
            use_computer("--continue", "move", x+307, y)
            window.update_idletasks()
            assert len({p for p in hover if x < p[0] < x+307}) >= 3, hover
            hover.clear()
            use_computer("--continue", "--smooth=false", "move", x, y)
            window.update_idletasks()
            assert not any(x < p[0] < x+307 for p in hover), hover
            profile.write_text(json.dumps({"cursor": {"required": True, "enabled": False}}))
            active()
            assert_pointer((x, y))
            assert window.focus_get() == field
            use_computer("--continue", "text", "CyberHand 42!")
            time.sleep(0.1)
            assert field.get() == "CyberHand 42!", repr(field.get())
            active()
            use_computer("--continue", "press", "home")
            active()
            use_computer("--continue", "press", "shift+end", "--duration-ms", 120)
            time.sleep(0.1)
            assert field.selection_present()
            active()
            use_computer("--continue", "text", "Test")
            active()
            use_computer("--continue", "press", "enter")
            time.sleep(0.1)
            assert field.get() == "Test", repr(field.get())
            x, y = pad.winfo_rootx() + 30, pad.winfo_rooty() + 30
            active()
            assert window.winfo_containing(x, y) == pad
            # Check what the toolkit actually received, including the
            # modifier on the button-up and its absence on the next click.
            buttons = []
            def record_button(event):
                buttons.append((event.state, event.time))

            bindings = [(name, pad.bind(name, record_button, add=True)) for name in
                        ("<ButtonPress-1>", "<ButtonRelease-1>")]
            use_computer("--continue", "drag", x, y, x+95, y+40, "--modifiers", "ctrl")
            assert_pointer((x+95, y+40))
            active()
            use_computer("--continue", "click", x+95, y+40, "--duration-ms", 130)
            for name, key in bindings:
                pad.unbind(name, key)
            assert [bool(state & 4) for state, _ in buttons] == [True, True, False, False], buttons
            assert 115 <= (buttons[3][1] - buttons[2][1]) % 2**32 <= 1000, buttons
            use_computer("--continue", "scroll", 0, 1)
            time.sleep(0.1)
            assert all(k in events for k in ("<ButtonPress-1>", "<ButtonRelease-1>",
                                               "<B1-Motion>", "<Return>")), events
            assert "<MouseWheel>" in events or "<Button-5>" in events, events
            # Draw only from native mouse events. Pause at each corner so a
            # window system that coalesces motion can present each vertex.
            path = [(x + dx, y + dy) for dx, dy in
                    [(0, 72), (71, 0), (114, 47), (174, -6), (246, 69), (299, 21), (355, 72)]]
            received = []

            def paint(event):
                if received:
                    a, b = received[-1]
                    pad.create_line(a - pad.winfo_rootx(), b - pad.winfo_rooty(), event.x, event.y,
                                    fill="#ffdf64", width=7, capstyle=tk.ROUND)
                received.append((event.x_root, event.y_root))

            keys = [(name, pad.bind(name, paint, add=True)) for name in ("<ButtonPress-1>", "<B1-Motion>")]
            presses, releases = (events.count(k) for k in ("<ButtonPress-1>", "<ButtonRelease-1>"))
            active()
            assert all(window.winfo_containing(*p) == pad for p in path)
            points = [n for p in path for _ in range(2) for n in p]
            result = use_computer("--session", task, "stroke", "--duration-ms", 780, *points)
            assert result["status"] == "ok", result
            window.update_idletasks()
            for name, key in keys:
                pad.unbind(name, key)
            assert_pointer(path[-1])
            assert events.count("<ButtonPress-1>") == presses + 1
            assert events.count("<ButtonRelease-1>") == releases + 1
            observed = iter(received)
            assert all(p in observed for p in path), (path, received)
            # Independently inspect the resulting pixels in a fresh JPEG.
            # Limit any retained artifact to the canvas, even on a real desktop.
            active()
            frame = use_computer("--session", task, *select, "screenshot")
            assert tuple(frame["origin"]) == origin
            with Image.open(frame["path"]) as image:
                for px, py in path:
                    p = (px - origin[0], py - origin[1])
                    r, g, b = image.getpixel(p)
                    assert r > 190 and g > 170 and b < 150, (p, r, g, b)
            # Ask the native backend for the board alone. Its origin must
            # map each painted vertex back to the same desktop pixel even
            # when the selected screen starts away from the desktop origin.
            left, top = pad.winfo_rootx(), pad.winfo_rooty()
            size = (pad.winfo_width(), pad.winfo_height())
            region = use_computer("--session", task, *select, "screenshot", "--region",
                                  left - origin[0], top - origin[1], *size)
            assert tuple(region["origin"]) == (left, top) and region["display"] == frame["display"]
            with Image.open(region["path"]) as board:
                assert board.size == size == (region["width"], region["height"])
                for px, py in path:
                    r, g, b = board.getpixel((px - left, py - top))
                    assert r > 190 and g > 170 and b < 150, ((px, py), r, g, b)
                if "--output" in sys.argv:
                    with Path(sys.argv[sys.argv.index("--output") + 1]).open("xb") as f:
                        board.save(f, format="PNG")
            # Deflect a real drag after the button goes down. The gesture
            # must yield at the new pixel without stopping the session or
            # pulling the user's pointer back to the planned destination.
            releases = events.count("<ButtonRelease-1>")
            takeover = (pad.winfo_rootx() + 310, pad.winfo_rooty() + 65)

            def interrupt(event):
                pad.event_generate("<Motion>", warp=True, x=310, y=65)

            key = pad.bind("<ButtonPress-1>", interrupt, add=True)
            active()
            try:
                moved = use_computer("--continue", "drag", x, y, x+140, y+35, fail=True)
            finally:
                pad.unbind("<ButtonPress-1>", key)
            assert moved["error_code"] == "pointer_busy" and moved["session"] == task, moved
            assert moved["pointer_notice"]["kind"] == "moving", moved
            assert moved["pointer_notice"]["actual"] == list(takeover), moved
            assert events.count("<ButtonRelease-1>") == releases + 1, events
            assert_pointer(takeover)
            # A new observation and an explicit retry in the same session
            # should complete normally. Only the stop shortcut below may
            # write an interruption or prevent the next gesture.
            active()
            assert use_computer("--continue", "screenshot")["session"] == task
            resumed = use_computer("--continue", "drag", x, y, x+140, y+35)
            assert resumed["status"] == "ok" and resumed["session"] == task, resumed
            assert events.count("<ButtonRelease-1>") == releases + 2, events
            assert_pointer((x+140, y+35))

            # A different storage directory cannot bypass the physical lock.
            # Wait for a fresh marker so the second process cannot win startup.
            marker = Path(store) / "sessions" / (task + ".cursor")
            if daemon:
                # A reused listener thread must not combine two single taps
                # from consecutive actions, even on the very same session.
                profile.write_text(json.dumps({"stop": {"interval_ms": 2000}}))
                for _ in range(2):
                    previous = marker.read_bytes()
                    with subprocess.Popen([binary, "use", "--session", task, "wait", "200"],
                                          env=env, stdout=subprocess.PIPE,
                                          creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)) as short:
                        deadline = time.monotonic() + 3
                        while marker.read_bytes() == previous and time.monotonic() < deadline:
                            time.sleep(.005)
                        time.sleep(.06)
                        assert short.poll() is None
                        tap("esc")
                        assert json.loads(short.communicate(timeout=3)[0])["status"] == "ok"
                profile.write_text("{}")
            previous = marker.read_bytes()
            with subprocess.Popen([binary, "use", "--session", task, "--cursor-detail",
                                   "pointer", "wait", "8000"], env=env, stdout=subprocess.PIPE,
                                  creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)) as waiting:
                deadline = time.monotonic() + 6
                while marker.read_bytes() == previous and time.monotonic() < deadline:
                    time.sleep(.01)
                assert waiting.poll() is None
                other = dict(env, CYBERHAND_HOME=str(Path(store) / "other"))
                conflict = subprocess.run([binary, "use", "wait", "1"], env=other,
                                          capture_output=True, timeout=5,
                                          creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
                assert conflict.returncode and "coordinate input is busy" in json.loads(conflict.stdout)["error"]
                if os.name == "nt":
                    assert_cursor_tip(window.winfo_pointerxy())
                pad.event_generate("<Motion>", warp=True, x=280, y=35)
                if os.name == "nt":
                    assert_cursor_tip((pad.winfo_rootx()+280, pad.winfo_rooty()+35))
                active()
                try:
                    user_key("esc", True)
                    user_key("esc", True)
                    time.sleep(.08)
                finally:
                    user_key("esc", False)
                time.sleep(.45)
                tap("esc")
                time.sleep(.1)
                assert waiting.poll() is None, "motion, repeat or slow presses stopped the task"
                tap("f8", "esc", "f8", "esc")
                time.sleep(.08)
                assert waiting.poll() is None, "unrelated key did not break the sequence"
                tap("esc")
                stop = json.loads(waiting.communicate(timeout=5)[0])
                assert waiting.returncode == 0 and stop["status"] == "handoff", stop
                assert stop["reason"] == "user_stop" and "user stopped" in stop["message"], stop

            # Reload a custom sequence without restarting the daemon. A
            # release must precede the next press even for different keys.
            profile.write_text(json.dumps({"stop": {"keys": ["F8", "f9", "f8"], "interval_ms": 250}}))
            previous = marker.read_bytes()
            with subprocess.Popen([binary, "use", "--session", task, "wait", "4000"], env=env,
                                  stdout=subprocess.PIPE,
                                  creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)) as waiting:
                deadline = time.monotonic() + 3
                while marker.read_bytes() == previous and time.monotonic() < deadline:
                    time.sleep(.01)
                time.sleep(.1)
                tap("esc", "esc", "f9", "f8", "f8", "f9")
                time.sleep(.31)
                tap("f8")
                time.sleep(.08)
                assert waiting.poll() is None, "wrong sequence or stale prefix"
                tap("f9", "f8")
                result = json.loads(waiting.communicate(timeout=2)[0])
                assert result["status"] == "handoff" and result["reason"] == "user_stop", result
            profile.write_text("{}")
            if os.name == "nt":
                class CursorInfo(ctypes.Structure):
                    _fields_ = [("size", ctypes.c_uint), ("flags", ctypes.c_uint),
                                ("cursor", ctypes.c_void_p), ("point", ctypes.c_long * 2)]
                def assert_native_cursor():
                    # cbSize is an input on each call. It can be zero in the
                    # returned structure, even when the query succeeded.
                    info = CursorInfo(ctypes.sizeof(CursorInfo))
                    assert user.GetCursorInfo(ctypes.byref(info)), "cannot read cursor state"
                    assert info.flags & 1, ("native cursor hidden", info.flags)

                assert_native_cursor()
                assert not user.FindWindowW("STATIC", "CyberHand cursor")
            log = (Path(store) / "sessions" / (task + ".jsonl")).read_text()
            assert log.count('"role":"interrupted"') == 2
            assert "CyberHand 42!" not in log and "jpeg_base64" not in log and first.name not in log
            other = use_computer("screenshot")
            assert other["session"] != task and Path(other["path"]).parent == folder.with_name(other["session"])
            with HTTPServer(("127.0.0.1", 0), LocalModel) as server:
                server.scenario = "resume"
                server.counts = []
                server.root = Path(store) / "sessions"
                target = (pad.winfo_rootx() + 75, pad.winfo_rooty() + 45)
                server.target = (target[0] - origin[0], target[1] - origin[1])
                model = dict(model="gpt-6.1-terra", supports_skydive=False,
                             image_url=f"http://127.0.0.1:{server.server_port}/chat/completions")
                config = dict(default="test", models={"test": model})
                (Path(store) / "config.json").write_text(json.dumps(config))
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    call("exec", "--skydive", "test", fail=True)
                    result = call("exec", "--vision", "on-demand", "inspect")
                    assert result["status"] == "handoff", result
                    task = result["session"]
                    assert use_computer("--continue", "screenshot")["session"] == task
                    final = call("exec", "--session", task, "--vision", "single", "continue")
                    assert final["status"] == "done" and final["session"] == task, final
                    assert server.counts == [0, 1, 1], server.counts
                    counts = {"resume": server.counts}
                    for mode, expected in [("on-demand", [0, 1, 0]), ("single", [1, 1]),
                                           ("continuous", [1, 1]), ("broken", [1])]:
                        server.acted = False
                        server.before = set(server.root.glob("*.jsonl"))
                        server.scenario = mode
                        server.counts = []
                        broken = mode == "broken"
                        r = call("exec", *select, "--vision", "single" if broken else mode, "inspect", fail=broken)
                        assert server.acted, ("first action delayed until end of stream", mode)
                        assert r["actions"] == (1 if broken else 2), r
                        if mode == "single":
                            assert_pointer(target)
                            assert not (server.root / (r["session"] + ".sqlite")).exists()
                        assert r["frames"] == sum(expected) and server.counts == expected, (r, server.counts)
                        if broken:
                            assert "without [DONE]" in r["error"], r
                        else:
                            assert r["status"] == "done", r
                        counts[mode] = server.counts
                    server.scenario = "stop"
                    for case in ("lines", "openai-completions", "openai-responses", "anthropic-messages", "tool", "failure"):
                        server.case = case
                        server.requests = []
                        server.counts = []
                        server.cancelled = False
                        server.waiting = threading.Event()
                        server.reporting = threading.Event()
                        server.released = threading.Event()
                        if case != "lines":
                            api = case if case in ("openai-responses", "anthropic-messages") else "openai-completions"
                            # These native endpoints receive one screenshot
                            # before the stop. Declare that capability explicitly.
                            config["models"]["test"] = dict(model="test", api=api, input=["text", "image"],
                                base_url=f"http://127.0.0.1:{server.server_port}/v1")
                        profile.write_text(json.dumps(config))
                        before = set(server.root.glob("*.jsonl"))
                        active()
                        with subprocess.Popen([binary, "exec", *select, "--vision", "single", "inspect"],
                                              env=env, stdout=subprocess.PIPE,
                                              creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)) as child:
                            try:
                                assert server.waiting.wait(4), case
                                if case == "lines":
                                    log, = set(server.root.glob("*.jsonl")) - before
                                    deadline = time.monotonic() + 2
                                    while log.read_text().count('"role":"action"') != 3 or not f8_down():
                                        assert time.monotonic() < deadline, "model interrupted itself"
                                        time.sleep(.01)
                                assert not server.reporting.is_set()
                                tap("esc", "esc")
                                assert server.reporting.wait(3) and server.cancelled, case
                                assert not f8_down(), "held key survived into the stop report"
                                # A second process must acquire the physical input
                                # lock before the report has even been written.
                                assert use_computer("--no-cursor", "wait", 0)["status"] == "ok"
                                if os.name == "nt":
                                    # A different daemon may retain a hidden
                                    # surface between requests. Check every
                                    # owner and the actual compositor state.
                                    user.FindWindowExW.restype = wt.HWND
                                    user.FindWindowExW.argtypes = [wt.HWND, wt.HWND, wt.LPCWSTR, wt.LPCWSTR]
                                    hwnd = None
                                    while hwnd := user.FindWindowExW(None, hwnd, "STATIC", "CyberHand cursor"):
                                        owner = wt.DWORD()
                                        user.GetWindowThreadProcessId(wt.HWND(hwnd), ctypes.byref(owner))
                                        assert owner.value != child.pid and not cursor_presented(hwnd), owner.value
                                    assert_native_cursor()
                            finally:
                                server.released.set()
                                output = child.communicate(timeout=3)[0]
                            result = json.loads(output)
                        assert child.returncode == 0 and result["status"] == "handoff", result
                        assert result["reason"] == "user_stop" and result["frames"] == 1, result
                        assert result["actions"] == (3 if case == "lines" else 0), result
                        original, report = server.requests
                        assert "tools" in original and "tools" not in report
                        body = json.dumps(report)
                        assert "user stopped" in body and "interrupted" in body and "inspect" in body
                        assert "image/" not in body and "base64" not in body
                        if case in ("tool", "failure"):
                            assert result["report_error"] == "unavailable" and "report" not in result, result
                        else:
                            assert result["report"].startswith("Stopped by the user"), result
                        counts["stop-" + case] = server.counts
                finally:
                    server.shutdown()
                    thread.join()
            print(json.dumps(dict(platform=sys.platform, daemon=daemon, width=shot["width"],
                                  height=shot["height"], jpeg_bytes=len(data),
                                  text=field.get(), received=sorted(set(events)),
                                  handoff=final["message"], images=counts)))
    except Exception:
        failures.append(traceback.format_exc())
    finally:
        window.after(0, window.destroy)


def start():
    field.focus_force()
    window.after(200, lambda: threading.Thread(target=exercise, daemon=True).start())


window.after(300, start)
window.mainloop()
if failures:
    raise SystemExit(failures[0])
