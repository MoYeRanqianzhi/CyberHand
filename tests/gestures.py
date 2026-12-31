"""Draw in a real Tk canvas on a private 1600x900 Xvfb server.

The board paints only the events delivered to its window. Both the event
stream and a fresh screenshot must agree with the requested trajectory.
Use --stroke-samples N to time repeated, event-checked strokes separately.
"""
import _tkinter
from concurrent.futures import ThreadPoolExecutor
import base64
import ctypes as c
from http.server import BaseHTTPRequestHandler, HTTPServer
import io
import json
import math
import os
from pathlib import Path
import signal
import statistics
import subprocess
import sys
import tempfile
import time
import tkinter as tk

from PIL import Image
from displays import bind, number, ptr, xid, xvfb
from resident import connection, environment, invoke, service
from title_peer import serve_title


class Keyboard:
    """Read X11's real keyboard bitmap independently of the agent."""

    def __init__(self):
        x = c.CDLL("libX11.so.6")
        self.display = bind(x, "XOpenDisplay", ptr, c.c_char_p)(None)
        assert self.display
        self.query = bind(x, "XQueryKeymap", number, ptr, ptr)
        self.code = bind(x, "XKeysymToKeycode", c.c_ubyte, ptr, xid)
        self.mapping = bind(x, "XGetKeyboardMapping", c.POINTER(xid), ptr, c.c_ubyte, number, ptr)
        self.change = bind(x, "XChangeKeyboardMapping", number, ptr, number, number, ptr, number)
        self.free = bind(x, "XFree", number, ptr)
        self.root = bind(x, "XDefaultRootWindow", xid, ptr)(self.display)
        self.pointer = bind(x, "XQueryPointer", number, ptr, xid, ptr, ptr, ptr, ptr, ptr, ptr, ptr)
        self.get_focus = bind(x, "XGetInputFocus", number, ptr, ptr, ptr)
        self.set_focus = bind(x, "XSetInputFocus", number, ptr, xid, number, xid)
        self.lock_group = bind(x, "XkbLockGroup", number, ptr, c.c_uint, c.c_uint)
        self.sync = bind(x, "XSync", number, ptr, number)
        self.close = bind(x, "XCloseDisplay", number, ptr)
        self.fake = bind(c.CDLL("libXtst.so.6"), "XTestFakeKeyEvent",
                         number, ptr, c.c_uint, number, c.c_ulong)

    def held(self):
        bitmap = (c.c_ubyte * 32)()
        assert self.query(self.display, bitmap)
        return {code for code in range(256) if bitmap[code // 8] & (1 << (code % 8))}

    def user_key(self, code, down):
        assert self.fake(self.display, code, down, 0)
        self.sync(self.display, 0)

    def buttons(self):
        root, child, mask = xid(), xid(), c.c_uint()
        xy = [number() for _ in range(4)]
        assert self.pointer(self.display, self.root, c.byref(root), c.byref(child),
                            *(c.byref(n) for n in xy), c.byref(mask))
        return (mask.value >> 8) & 0x1f

    def rows(self, first=8, count=248):
        # Xvfb assigns the complete range 8..255. Compare server state,
        # including spare keycodes that the receiving widget never sees.
        width = number()
        raw = self.mapping(self.display, first, count, c.byref(width))
        assert raw and width.value
        try:
            return [tuple(raw[i*width.value:(i+1)*width.value]) for i in range(count)]
        finally:
            self.free(raw)

    def set_row(self, code, row):
        self.change(self.display, code, len(row), (xid * len(row))(*row), 1)
        self.sync(self.display, 0)

    def group(self, index):
        assert self.lock_group(self.display, 0x100, index)
        self.sync(self.display, 0)

    def focus(self):
        window, mode = xid(), number()
        assert self.get_focus(self.display, c.byref(window), c.byref(mode))
        return window.value

    def activate(self, window):
        # RevertToParent and CurrentTime match the managed Tk windows.
        assert self.set_focus(self.display, window, 2, 0)
        assert self.focus() == window


def exercise(binary, env):
    # Refuse a normal desktop even if the test flag was passed accidentally.
    if not __debug__ or sys.platform != "linux" or "--xvfb" not in sys.argv[2:]:
        raise SystemExit("Run on a private Xvfb with --xvfb and assertions enabled")
    display = os.environ["DISPLAY"].split(".")[0]
    assert display.startswith(":") and display[1:].isdigit()
    pid = int(Path(f"/tmp/.X{display[1:]}-lock").read_text())
    assert Path(f"/proc/{pid}/exe").resolve().name == "Xvfb"
    window = tk.Tk()
    assert (window.winfo_screenwidth(), window.winfo_screenheight()) == (1600, 900)
    window.overrideredirect(True)
    window.geometry("1600x900+0+0")
    canvas = tk.Canvas(window, bg="#edf1f7", highlightthickness=0)
    canvas.pack(fill="both", expand=True)
    canvas.create_text(84, 104, text="CyberHand   /   Continuous strokes", anchor="w",
                       fill="#162039", font=("DejaVu Sans", 29, "bold"))
    colors = ["#215cbe", "#923951", "#188165"]
    for i, label in enumerate(("One shot", "Daemon", "Persistent connection")):
        x = 310 + i*490
        canvas.create_rectangle(x-224, 204, x+224, 702, fill="white", outline="#dce2ea")
        canvas.create_text(x, 640, text=label, fill="#36415a", font=("DejaVu Sans", 17))
    window.update()
    assert window.winfo_containing(100, 300) == canvas
    events = []
    keys = []
    states = []
    keyboard = Keyboard()
    assert not keyboard.held()
    window.bind("<KeyPress>", lambda e: keys.append(("down", e.keysym, e.time)))
    window.bind("<KeyRelease>", lambda e: keys.append(("up", e.keysym, e.time)))
    canvas.focus_force()
    window.update()

    def record(kind, event):
        point = (event.x_root, event.y_root)
        if kind == "move" and events:
            canvas.create_line(*events[-1][1], *point, fill=ink, width=7, capstyle=tk.ROUND)
        events.append((kind, point, event.time, event.num))
        states.append(event.state)

    canvas.bind("<ButtonPress>", lambda e: record("down", e))
    canvas.bind("<B1-Motion>", lambda e: record("move", e))
    canvas.bind("<ButtonRelease>", lambda e: record("up", e))

    tick = tk.BooleanVar(window)

    def pump(until):
        # Check the subprocess and input state every millisecond. Keep Tk
        # dispatching events during the wait, since a sleeping GUI thread
        # can merge consecutive moves even when X11 received every vertex.
        limit = time.monotonic() + 15
        while not until():
            assert time.monotonic() < limit, events[-4:]
            window.after(1, tick.set, True)
            window.wait_variable(tick)
        window.update()

    def wait_for_text(field, pending):
        # update() drains the queue until idle, which can consume an entire
        # burst before the test changes the layout or closes the window.
        # Stop at the first event past 16 characters in the real text box.
        limit = time.monotonic() + 15
        while len(field.get("1.0", "end-1c")) <= 16:
            assert time.monotonic() < limit, "no text received"
            if not window.tk.dooneevent(_tkinter.DONT_WAIT):
                time.sleep(.001)
        assert not pending.done(), "text request ended before interruption"

    def launch(*args):
        return invoke(binary, env, *args)

    def run(send, *args):
        result = worker.submit(send, *map(str, args))
        pump(result.done)
        response = result.result()
        assert response["status"] == "ok", response
        return response

    def pointer_feedback(send, reject):
        # Tk and CyberHand own separate X connections. Move the actual
        # hotspot between two operations, independently of its overlay.
        first = run(send, "--no-cursor", "move", 130, 770)
        session = ("--session", first["session"], "--no-cursor")
        assert "pointer_notice" not in first, first
        canvas.event_generate("<Motion>", warp=True, x=226, y=777)
        window.update()
        assert window.winfo_pointerxy() == (226, 777)
        # Neither a read-only query nor a different task may consume the
        # original session's notice or inherit a cached device's history.
        assert run(send, "pointer")["data"]["at"] == [226, 777]
        assert "pointer_notice" not in run(send, "--no-cursor", "wait", 0)
        moved = run(send, *session, "move", 234, 773)
        update = moved["pointer_notice"]
        assert update["kind"] == "moved" and update["space"] == "desktop", moved
        assert update["previous"] == [130, 770] and update["actual"] == [226, 777], moved
        assert window.winfo_pointerxy() == (234, 773)
        assert "pointer_notice" not in run(send, *session, "--smooth", "move", 362, 752)
        # A wait can report drift once, but cannot approve a new scroll
        # destination on behalf of the caller. No wheel ticks may escape.
        canvas.event_generate("<Motion>", warp=True, x=267, y=748)
        window.update()
        events.clear()
        assert run(send, *session, "wait", 0)["pointer_notice"]["kind"] == "moved"
        assert "pointer_notice" not in run(send, *session, "wait", 0)
        failed = reject(*session, "scroll", "0", "2")
        window.update()
        assert failed["error_code"] == "pointer_moved", failed
        assert failed["pointer_notice"]["actual"] == [267, 748] and not events, failed
        assert "pointer_notice" not in run(send, *session, "move", 358, 748)

    def pointer_conflict(send):
        # A second window makes the model's previous target stale. Ensure
        # the action was rejected before it could move or click anywhere.
        other = tk.Toplevel(window)
        other.overrideredirect(True)
        other.geometry("84x66+1250+752")
        window.update()
        canvas.focus_force()
        window.update()
        first = run(send, "--no-cursor", "screenshot", "--base64")
        session = ("--session", first["session"], "--no-cursor")
        other.focus_force()
        other.event_generate("<Motion>", warp=True, x=12, y=14)
        window.update()
        events.clear()
        before = window.winfo_pointerxy()
        assert run(send, *session, "wait", 0)["pointer_notice"]["kind"] == "moved"
        failed = send(*session, "click", "510", "780")
        window.update()
        assert failed["error_code"] == "focus_changed", failed
        assert failed["pointer_notice"]["actual"] == list(before), failed
        assert window.winfo_pointerxy() == before and not events, events

        # Confine the pointer to a real X window. XTEST accepts the motion
        # request, yet the server cannot reach the requested pixel. Compare
        # the failure to the application's independent physical readback.
        x = c.CDLL("libX11.so.6")
        grab = bind(x, "XGrabPointer", number, ptr, xid, number, c.c_uint,
                    number, number, xid, xid, xid)
        release = bind(x, "XUngrabPointer", number, ptr, xid)
        assert grab(keyboard.display, keyboard.root, 0, 0, 1, 1, other.winfo_id(), 0, 0) == 0
        try:
            for op in ("move", "click"):
                failed = send(*session, op, "510", "780")
                assert failed["error_code"] == "pointer_unreachable", failed
                notice = failed["pointer_notice"]
                assert notice["kind"] == "target_missed" and notice["target"] == [510, 780], failed
                assert notice["actual"] == list(window.winfo_pointerxy()) != notice["target"]
                assert not keyboard.buttons() and not events
            # run exits on the first failed tool. A script cannot forward
            # that tool's return value, so the outer receipt must carry it.
            result = subprocess.run([binary, "run", "--no-cursor",
                'return await tools.computer_use({actions:[{type:"move",at:[510,780]}]})'],
                env=env, capture_output=True, timeout=10)
            failed = json.loads(result.stdout)
            assert result.returncode and failed["error_code"] == "pointer_unreachable", failed
            assert failed["pointer_notice"]["actual"] == list(window.winfo_pointerxy()), failed
            assert failed["failed_index"] == 0 and failed["executed"] == 0
        finally:
            release(keyboard.display, 0)
            keyboard.sync(keyboard.display, 0)
            other.destroy()
            canvas.focus_force()
            window.update()
        # A conflict is recoverable. No earlier action or stop is replayed.
        run(send, *session, "screenshot", "--base64")
        assert "pointer_notice" not in run(send, *session, "move", 510, 780)
        assert window.winfo_pointerxy() == (510, 780)

        # Deflect an actual held stroke. The release guard should let go
        # at the new position without dragging back to its scheduled path.
        events.clear()
        pending = worker.submit(send, *session, "stroke", "--duration-ms", "1200",
                                "510", "780", "510", "780", "870", "780")
        pump(lambda: events and events[0][0] == "down")
        canvas.event_generate("<Motion>", warp=True, x=530, y=812)
        pump(pending.done)
        failed = pending.result()
        assert failed["error_code"] == "pointer_busy", failed
        assert failed["pointer_notice"]["actual"] == [530, 812], failed
        assert not keyboard.buttons() and window.winfo_pointerxy() == (530, 812)
        assert sum(e[0] == "up" for e in events) == 1
        assert run(send, *session, "wait", 0)["status"] == "ok"
        print("pointer changes, focus switch, constrained motion and held release verified", flush=True)

    def model_feedback(mode):
        # A loopback model changes the real desktop *after* receiving an
        # image. Check the next wire request, not just the CLI's final JSON.
        # Serving on the Tk thread lets us switch windows deterministically.
        events.clear()
        requests = []
        other = tk.Toplevel(window)
        other.overrideredirect(True)
        other.geometry("84x66+1250+752")
        canvas.focus_force()
        window.update()
        direct = mode == "agent"
        lines = mode == "lines"

        class Model(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                if serve_title(self, payload):
                    return
                requests.append(payload)
                step = len(requests) - int(direct)
                tool = "computer_use" if direct else "computer"
                if step == 0:
                    args = {"observe": "screenshot"}
                elif step == 1:
                    canvas.event_generate("<Motion>", warp=True, x=249, y=742)
                    window.update()
                    args = {"actions": [{"type": "move", "at": [316, 773]}]}
                elif step == 2:
                    other.focus_force()
                    other.event_generate("<Motion>", warp=True, x=10, y=12)
                    window.update()
                    args = {"actions": [{"type": "click", "at": [503, 777]},
                                        {"type": "click", "at": [587, 782]}]}
                    if lines:
                        # The wait succeeds, but cannot authorize either
                        # click or the stale completion line that follows.
                        args["actions"].insert(0, {"type": "wait", "ms": 1})
                        args["actions"].append({"type": "handoff", "completed": True, "text": "stale"})
                else:
                    tool = "handoff"
                    args = {"completed": True, "text": "received"}
                if lines:
                    actions = args.get("actions", [{"type": tool, **args}])
                    message = {"content": "\n".join(map(json.dumps, actions))}
                    reason = "stop"
                else:
                    message = {"tool_calls": [{"id": f"step_{step}", "type": "function",
                               "function": {"name": tool, "arguments": json.dumps(args)}}]}
                    reason = "tool_calls"
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({"choices": [{"message": message, "finish_reason": reason}]}).encode())

        with tempfile.TemporaryDirectory() as home, HTTPServer(("127.0.0.1", 0), Model) as peer:
            peer.timeout = .02
            url = f"http://127.0.0.1:{peer.server_port}/v1"
            if lines:
                config = {"default": "test", "models": {"test": {
                    "model": "test", "image_url": url + "/chat/completions"}}}
            else:
                provider = {"base_url": url, "models": [{"id": "test", "input": ["text", "image"]}]}
                Path(home, "models.json").write_text(json.dumps({"providers": {"local": provider}}))
                config = {"agent": {"model": "local/test"}, "exec": {"model": "local/test"}}
            Path(home, "config.json").write_text(json.dumps(config))
            command = ["agent"] if direct else ["exec", "--vision", "single"]
            pending = worker.submit(subprocess.run, [binary, *command, "check the pointer"],
                                    env=environment(home), capture_output=True, timeout=20)
            while not pending.done():
                peer.handle_request()
                window.update()
            result = pending.result()
            assert not result.returncode, (result.stdout[:700], result.stderr[:350])
        assert len(requests) == 3 + int(direct), len(requests)
        # The earlier desktop call was delivered. Both clicks from the old
        # view must be skipped, with no automatic retries or user_stop.
        def feedback(request):
            return "\n".join(m["content"] for m in request["messages"]
                             if isinstance(m.get("content"), str) and m["role"] != "system")
        moved = feedback(requests[-2])
        failed = feedback(requests[-1])
        assert "pointer_notice" in moved and "moved" in moved and "249" in moved, moved[-800:]
        count = int(lines)
        assert "focus_changed" in failed and f'"executed":{count}' in failed, failed[-800:]
        assert f'"failed_index":{count}' in failed, failed[-800:]
        assert not events and window.winfo_pointerxy() == (1260, 764), events
        other.destroy()
        canvas.focus_force()
        window.update()
        print(mode, "received pointer notice and skipped stale clicks", flush=True)

    def check_chords(send):
        # Let Tk's own listbox bindings change the selection. Ctrl-click
        # must preserve the previous item rather than just emit an event.
        choices = tk.Listbox(window, selectmode="extended", exportselection=False)
        choices.insert("end", "One", "Two", "Three", "Four")
        choices.place(x=950, y=704, width=245, height=138)
        window.update()

        def row(i):
            x, y, _, height = choices.bbox(i)
            return choices.winfo_rootx() + x + 3, choices.winfo_rooty() + y + height // 2

        run(send, "click", *row(0))
        run(send, "click", *row(2), "--modifiers", "ctrl")
        assert choices.curselection() == (0, 2), choices.curselection()
        run(send, "click", *row(3), "--modifiers", "shift")
        assert choices.curselection() == (0, 2, 3), choices.curselection()
        choices.destroy()
        canvas.focus_force()
        window.update()
        for args in [
            ["click", 520, 780, "--duration-ms", 125],
            ["double", 580, 780],
            ["drag", 640, 780, 750, 810],
            ["stroke", "--duration-ms", 150, 680, 795, 780, 765, 880, 795],
            ["scroll", 0, 2, "--at", 940, 785],
        ]:
            keys.clear()
            states.clear()
            events.clear()
            run(send, *args, "--modifiers", "ctrl+shift")
            assert states and all(state & 5 == 5 for state in states), (args, states)
            assert [(k, name) for k, name, _ in keys] == [
                ("down", "Control_L"), ("down", "Shift_L"),
                ("up", "Shift_L"), ("up", "Control_L")], (args, keys)
            if args[0] == "click":
                assert 115 <= events[-1][2] - events[0][2] <= 600, events
            assert not keyboard.held()
        keys.clear()
        run(send, "press", "ctrl+shift", "--duration-ms", 140)
        assert [(k, name) for k, name, _ in keys] == [
            ("down", "Control_L"), ("down", "Shift_L"),
            ("up", "Shift_L"), ("up", "Control_L")], keys
        assert 130 <= keys[-1][2] - keys[0][2] <= 600, keys
        assert not keyboard.held()
        print("native selection, modified gestures and timed keys verified", flush=True)

    def check_text(send):
        # The first sample and the cancellation probe run in independent
        # processes. Yield the connected cursor's physical lease to each.
        run(send, "--no-cursor", "wait", 0)
        editor = tk.Toplevel(window)
        field = tk.Text(editor)
        field.pack()
        editor.update()
        field.focus_force()
        window.update()
        original = keyboard.rows()
        # More distinct symbols than a full set of temporary rows, plus
        # a partial batch. The widget must see each value in order.
        distinct = "".join(chr(0x4e00 + i) for i in range(35))
        for submit, sample in [(lambda *a: launch("--once", *a), "AbCd\r\nEfG"),
                               (send, "cyberHAND 42!\n" * 256),
                               (send, "中文" * 135 + "x中文"), (send, "Hi.测试中文.1"),
                               (send, "中文 A12\r\n" * 34 + "第三行" + "a" * 64 + "中"),
                               (send, distinct + "012" + distinct[::-1]), (send, "café ÉéÄ")]:
            field.delete("1.0", "end")
            run(submit, "text", sample)
            assert field.get("1.0", "end-1c") == sample.replace("\r\n", "\n")
            assert not keyboard.held() and keyboard.rows() == original

        # Hold an unrelated key from a second X11 client. Use two managed
        # windows so switching them changes the actual server focus.
        other = keyboard.code(keyboard.display, 0xffc9)  # F12
        assert other
        alternate = tk.Toplevel(window)
        destination = tk.Entry(alternate)
        destination.pack()
        alternate.update()
        destination.focus_force()
        window.update()
        target = keyboard.focus()
        field.focus_force()
        window.update()
        assert target > 1 and target != keyboard.focus()
        sample = "abc" * 512
        for switch in (False, True):
            field.delete("1.0", "end")
            pending = worker.submit(send, "text", sample)
            wait_for_text(field, pending)
            keyboard.user_key(other, True)
            try:
                time.sleep(.06)
                window.update()
                prefix = field.get("1.0", "end-1c")
                assert sample.startswith(prefix) and not pending.done()
                if switch:
                    keyboard.activate(target)
                    window.update()
                time.sleep(.06)
                window.update()
                assert field.get("1.0", "end-1c") == prefix and keyboard.held() == {other}
            finally:
                keyboard.user_key(other, False)
            pump(pending.done)
            response = pending.result()
            if switch:
                assert response["status"] == "error" and "focus" in response["error"], response
                assert field.get("1.0", "end-1c") == prefix and not destination.get()
                field.focus_force()
                window.update()
            else:
                assert response["status"] == "ok" and field.get("1.0", "end-1c") == sample
            assert not keyboard.held()
        # Switch from a separate X client, without pausing the sender.
        # Switching inside Tk would retarget even events that were already
        # queued for the old field before the server's FocusOut.
        field.delete("1.0", "end")
        pending = worker.submit(send, "text", "AbC" * 512)
        wait_for_text(field, pending)
        keyboard.activate(target)
        window.update()
        pump(pending.done)
        response = pending.result()
        assert response["status"] == "error" and "focus" in response["error"], response
        assert window.focus_get() == destination
        assert not destination.get() and not keyboard.held()
        alternate.destroy()
        field.focus_force()
        window.update()

        # A stop ends the bridge. Give a separate connection the lease
        # and stop it between shifted strokes, including modifier cleanup.
        field.delete("1.0", "end")
        run(send, "--no-cursor", "wait", 0)
        with connection(binary, env) as interruptible:
            pending = worker.submit(interruptible, "text", "ABC" * 1024)
            wait_for_text(field, pending)
            stop_keys()
            pump(pending.done)
            response = pending.result()
            assert response["status"] == "handoff" and response["reason"] == "user_stop", response
            assert not keyboard.held() and keyboard.rows() == original

        # A layout change must stop an ongoing request. The next request
        # on this same connection must use the replacement mapping.
        a, b = (keyboard.code(keyboard.display, ord(key)) for key in "ab")
        assert a and b and a != b
        # Cancel while a real Unicode mapping is installed. SIGINT drops
        # the local future, so no daemon or following request can repair it.
        available = [i for i, row in enumerate(original) if not any(row)]
        spare = available[-1] + 8
        run(send, "--no-cursor", "wait", 0)
        with subprocess.Popen([binary, "use", "--once", "text", "中文" * 512],
                              env=env, stdout=subprocess.PIPE) as running:
            pump(lambda: any(keyboard.rows(spare, 1)[0]))
            running.send_signal(signal.SIGINT)
            pump(lambda: running.poll() is not None)
            assert "interrupted" in json.loads(running.stdout.read())["error"]
        assert not keyboard.held() and keyboard.rows() == original

        # If another client reclaims a keycode with the full batch in use,
        # cancellation must preserve its symbol and restore the other rows.
        def all_borrowed():
            current = keyboard.rows()
            return all(any(current[i]) for i in available[-16:])

        pending = worker.submit(send, "text", distinct[:16] * 128)
        pump(all_borrowed)
        try:
            keyboard.set_row(spare, original[a-8])
            pump(pending.done)
            response = pending.result()
            assert response["status"] == "error" and "layout" in response["error"], response
            changed = keyboard.rows()
            assert changed[spare-8] == original[a-8]
            changed[spare-8] = original[spare-8]
            assert changed == original
        finally:
            keyboard.set_row(spare, original[spare-8])

        field.delete("1.0", "end")
        pending = worker.submit(send, "text", "abc" * 1024)
        wait_for_text(field, pending)
        try:
            keyboard.set_row(a, original[b-8])
            keyboard.set_row(b, original[a-8])
            pump(pending.done)
            response = pending.result()
            assert response["status"] == "error" and "layout" in response["error"], response
            assert not keyboard.held()
            field.delete("1.0", "end")
            run(send, "text", "abaABC")
            assert field.get("1.0", "end-1c") == "abaABC"
        finally:
            keyboard.set_row(a, original[a-8])
            keyboard.set_row(b, original[b-8])
        assert keyboard.rows() == original
        # XKB can change the active group without touching any keymap
        # row. German exchanges Y and Z, making stale group use visible
        # even if the toolkit accepts every generated key.
        subprocess.run(["setxkbmap", "-layout", "us,de"], check=True)
        try:
            for group in (0, 1):
                keyboard.group(group)
                window.update()
                field.delete("1.0", "end")
                run(send, "text", "zZ yY 123 A!B")
                run(send, "press", "y")
                assert field.get("1.0", "end-1c") == "zZ yY 123 A!By"
            field.delete("1.0", "end")
            pending = worker.submit(send, "text", "abc" * 1024)
            wait_for_text(field, pending)
            keyboard.group(0)
            pump(pending.done)
            response = pending.result()
            assert response["status"] == "error" and "layout" in response["error"], response
            assert not keyboard.held()
        finally:
            keyboard.group(0)
            subprocess.run(["setxkbmap", "-layout", "us"], check=True)
        editor.destroy()
        canvas.focus_force()
        window.update()
        print("long and Unicode text, line endings and live remapping verified", flush=True)

    def close_target(send, action):
        # A managed top level gets actual X11 input focus. Override-redirect
        # popups only move Tk's logical focus and can leave PointerRoot set.
        target = tk.Toplevel(window)
        target.geometry("320x130+100+200")
        field = tk.Text(target)
        field.pack()
        target.update()
        field.focus_force()
        window.update()
        if action == "press":
            pending = worker.submit(send, "press", "ctrl+shift", "--duration-ms", "4000")
            pump(lambda: len(keyboard.held()) == 2)
        elif action == "click":
            pending = worker.submit(send, "click", "150", "250", "--duration-ms", "4000",
                                    "--modifiers", "ctrl+shift")
            pump(lambda: keyboard.buttons() == 1)
        else:
            pending = worker.submit(send, "text", "abc" * 1024)
            wait_for_text(field, pending)
        target.destroy()
        canvas.focus_force()
        window.update()
        start = time.monotonic()
        pump(pending.done)
        response = pending.result()
        assert response["status"] == "error", response
        assert time.monotonic() - start < 1
        assert not keyboard.held() and not keyboard.buttons()
        print(action, "released after target closed", flush=True)

    def hide_drag_source(send):
        # Keep keyboard focus independent of the drag source. With F12
        # held, hide the source before the next scheduled window check.
        source = tk.Toplevel(window)
        source.geometry("280x108+300+710")
        editor = tk.Toplevel(window)
        editor.geometry("130x70+40+700")
        window.update()
        run(send, "move", 320, 760)
        editor.focus_force()
        window.update()
        focus = keyboard.focus()
        key = keyboard.code(keyboard.display, 0xffc9)
        assert focus > 1 and key and window.winfo_containing(320, 760) == source
        pending = worker.submit(send, "stroke", "--duration-ms", "500",
                                "320", "760", "820", "760")
        pump(lambda: keyboard.buttons() == 1 or pending.done())
        assert not pending.done() and keyboard.focus() == focus
        keyboard.user_key(key, True)
        try:
            time.sleep(.045)
            at = window.winfo_pointerxy()
            source.withdraw()
            window.update()
            # Tk can move focus to PointerRoot when withdrawing a window.
            keyboard.activate(focus)
            assert keyboard.buttons() == 1
        finally:
            keyboard.user_key(key, False)
        pump(pending.done)
        response = pending.result()
        assert response["status"] == "error" and "drag source window" in response["error"], response
        assert not keyboard.buttons() and not keyboard.held()
        assert window.winfo_pointerxy() == at, (at, window.winfo_pointerxy())
        source.destroy()
        editor.destroy()
        canvas.focus_force()
        window.update()
        print("hidden source rejected before motion resumed", flush=True)

    def interrupt_keys(how):
        # A user-held Right Shift must survive release of synthetic Left
        # Shift. Ordinary key presses alone must not stop the operation.
        ctrl, shift, other = (keyboard.code(keyboard.display, sym) for sym in (0xffe3, 0xffe1, 0xffe2))
        assert ctrl and shift and other
        keys.clear()
        args = ["--once"] if how == "once" else []
        with subprocess.Popen([binary, "use", *args, "press", "ctrl+shift", "--duration-ms", "4000"],
                              env=env, stdout=subprocess.PIPE) as running:
            pump(lambda: keyboard.held() == {ctrl, shift})
            started = time.monotonic()
            try:
                if how == "user":
                    keyboard.user_key(other, True)
                    time.sleep(.09)
                    assert running.poll() is None and keyboard.held() == {ctrl, shift, other}
                    keyboard.user_key(other, False)
                    stop_keys()
                    keyboard.user_key(other, True)
                else:
                    running.send_signal(signal.SIGINT)
                pump(lambda: running.poll() is not None and not keyboard.held() & {ctrl, shift})
                response = json.loads(running.stdout.read())
                if how == "user":
                    assert response["reason"] == "user_stop" and keyboard.held() == {other}, response
                else:
                    assert running.returncode and "interrupted" in response["error"], response
                assert time.monotonic() - started < 1
            finally:
                if how == "user":
                    keyboard.user_key(other, False)
        assert not keyboard.held()
        print(how, "interrupted a held chord", flush=True)

    def draw(send, points, duration, mode, *, pause=False):
        events.clear()
        args = ["stroke", "--duration-ms", str(duration), *(str(n) for p in points for n in p)]
        result = worker.submit(send, *args)
        if pause:
            # Block input for nine 8 ms segments. Draining the backlog
            # immediately after release lets Tk fold several corners
            # into a single motion event even on a responsive desktop.
            pump(lambda: len(events) >= 9 or result.done())
            assert not result.done()
            key = keyboard.code(keyboard.display, 0xffc9)  # F12
            assert key
            keyboard.user_key(key, True)
            try:
                time.sleep(.072)
            finally:
                keyboard.user_key(key, False)
        pump(result.done)
        response = result.result()
        execution = "once" if mode == "once" else "daemon"
        assert response["status"] == "ok" and response["execution"] == execution, response
        assert [(kind, p, b) for kind, p, _, b in events if kind != "move"] == [
            ("down", points[0], 1), ("up", points[-1], 1)], events
        # An endpoint-only check would miss an entire skipped loop or a
        # shortcut through a vertex. Check ordered points and the final image.
        actual = iter(e[1] for e in events if e[0] == "move")
        for a, b in zip(points, points[1:]):
            assert a == b or b in actual, (b, events)
        if pause:
            # Server timestamps expose a burst even if this particular
            # run happened to dispatch every move before the next one.
            times = [t for kind, _, t, _ in events if kind == "move"]
            assert all(a != b for a, b in zip(times, times[1:])), times
        elapsed = (events[-1][2] - events[0][2]) % 2**32
        assert duration - 10 <= elapsed <= duration + 500, (duration, elapsed)
        if mode != "benchmark":
            print(mode, len(points), "vertices", len(events)-2, "moves", elapsed, "ms", flush=True)
        return elapsed

    corners = [(130 + i * 13, 325 + i % 2 * 24) for i in range(61)]

    def measure_strokes(samples):
        from benchmark import log, resources

        # Compare the same connected task with a live cursor. The elapsed
        # time is the application's down-to-up interval, independent of
        # startup and IPC. Charge all requests to the CPU totals, including
        # the first cursor paint. Xvfb also does work for Tk and its canvas.
        assert samples > 0
        with service(binary, env) as daemon, connection(binary, env) as send:
            first = send("--no-cursor", "wait", "0")
            assert first["status"] == "ok", first
            sid = first["session"]

            def submit(*args):
                response = send("--session", sid, *args)
                assert response["status"] == "ok" and response["session"] == sid and response["cursor"], response
                return response

            times = []
            before = resources(daemon)
            server = resources(pid)
            for _ in range(samples):
                states.clear()
                times.append(draw(submit, corners, 480, "benchmark"))
                assert len(events) == len(corners) + 1, events
                assert not keyboard.buttons() and not keyboard.held()
                canvas.delete("all")
                window.update()
            after = resources(daemon)
            log(samples=samples, segments=len(corners) - 1, median_ms=statistics.median(times),
                p95_ms=sorted(times)[math.ceil(.95 * samples) - 1],
                service_cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3),
                xvfb_cpu_ms=round(resources(pid)["cpu_ms"] - server["cpu_ms"], 3), service=after)

    def stop_keys():
        esc = keyboard.code(keyboard.display, 0xff1b)
        for _ in range(2):
            keyboard.user_key(esc, True)
            keyboard.user_key(esc, False)

    def interrupt(how, *, script=False):
        events.clear()
        command = [binary, "use", "stroke", "--duration-ms", "4000",
                   "100", "790", "100", "790", "1300", "790", "--modifiers", "ctrl+shift"]
        if script:
            # The stop lands after one complete operation and before the
            # held gesture releases. Neither the tail nor another call may run.
            command = [binary, "run", """
                await tools.computer_use({actions:[
                    {type:"wait",ms:0},
                    {type:"modified",modifiers:["ctrl","shift"],action:{
                        type:"stroke",duration_ms:4000,points:[[100,790],[100,790],[1300,790]]}},
                    {type:"click",at:[500,790]}
                ]})
                return await tools.computer_use({actions:[{type:"click",at:[600,790]}]})
            """]
        with subprocess.Popen(command, env=env, stdout=subprocess.PIPE) as running:
            pump(lambda: events and events[0][0] == "down")
            started = time.monotonic()
            if how == "takeover":
                canvas.event_generate("<Motion>", warp=True, x=210, y=812)
                window.update()
                time.sleep(.04)
                assert running.poll() is None and keyboard.buttons() == 1
                stop_keys()
            elif how == "cancel":
                running.send_signal(signal.SIGINT)
            else:
                # Replace the output during the held pause. All target pixels
                # are still valid root coordinates, but the old screen is gone.
                xvfb()
            pump(lambda: running.poll() is not None and any(e[0] == "up" for e in events))
            response = json.loads(running.stdout.read())
            if script:
                assert response["calls"] == response["executed"] == 1, response
                assert response["partial"] and "result" not in response, response
            assert [e[0] for e in events].count("up") == 1
            assert not keyboard.held()
            assert all(e[1][0] < 300 for e in events), events[-4:]
            if how == "takeover":
                assert response["status"] == "handoff" and response["reason"] == "user_stop", response
            else:
                expected = "interrupted" if how == "cancel" else "display changed"
                assert running.returncode and expected in response["error"], response
            elapsed = time.monotonic() - started
            assert elapsed < 1, (how, elapsed)
            print("run" if script else "use", how, "released after", round(elapsed * 1000), "ms", flush=True)

    star = [(round(310+162*math.sin(4*math.pi*i/5)), round(430-162*math.cos(4*math.pi*i/5)))
            for i in range(6)]
    star.insert(2, star[1])
    loop = [(round(800+170*math.sin(t)), round(420+98*math.sin(2*t)))
            for t in (math.tau*i/64 for i in range(65))]
    flower = [(round(1290+162*math.cos(5*t)*math.sin(t)),
               round(430-162*math.cos(5*t)*math.cos(t)))
              for t in (math.pi*i/120 for i in range(121))]
    with ThreadPoolExecutor(max_workers=1) as worker:
        ink = colors[0]
        if "--stroke-samples" in sys.argv[2:]:
            measure_strokes(int(sys.argv[sys.argv.index("--stroke-samples") + 1]))
            keyboard.close(keyboard.display)
            window.destroy()
            return
        pointer_feedback(launch, lambda *args: invoke(binary, env, *args, fail=True))
        for mode in ("agent", "exec", "lines"):
            model_feedback(mode)
        draw(launch, star, 720, "once")
        run(launch, "press", "shift", "--duration-ms", 70)
        assert not keyboard.held()
        with service(binary, env), connection(binary, env) as send:
            ink = colors[1]
            draw(launch, loop, 1024, "daemon")
            ink = colors[2]
            draw(send, flower, 1920, "connect")
            window.update()
            # Read while the last stroke is still under the cursor. Keep
            # Tk's event loop paused so an Expose repaint cannot mask a
            # missing patch of ink underneath the arrow or its label.
            retained = send("screenshot", "--base64")
            shot = send("--no-cursor", "screenshot", "--base64")
            assert retained["jpeg_base64"] == shot["jpeg_base64"], "cursor changed the capture"
            raw = base64.b64decode(shot["jpeg_base64"], validate=True)
            with Image.open(io.BytesIO(raw)) as image:
                for path in (star, loop, flower):
                    for a, b in zip(path, path[1:]):
                        for i in range(5):
                            sample = tuple(round((x*(4-i)+y*i)/4) for x, y in zip(a, b))
                            assert min(image.getpixel(sample)) < 150, sample
            if "--output" in sys.argv:
                with Path(sys.argv[sys.argv.index("--output")+1]).open("xb") as f:
                    f.write(raw)
            pointer_feedback(send, send)
            pointer_conflict(send)
            draw(send, corners, 480, "connect", pause=True)
            events.clear()
            previous = window.winfo_pointerxy()
            bad = send("stroke", "--duration-ms", "80", "100", "780", "500", "780", "1600", "800")
            window.update()
            assert "outside display" in bad["error"] and not events and window.winfo_pointerxy() == previous
            for args, button, count, end in [
                (["double", "220", "770", "right"], 3, 2, (220, 770)),
                (["drag", "240", "770", "360", "770", "middle"], 2, 1, (360, 770)),
                (["scroll", "0", "12", "--at", "600", "790"], 5, 12, (600, 790)),
                (["scroll", "0", "-12"], 4, 12, (600, 790)),
            ]:
                events.clear()
                assert send(*args)["status"] == "ok"
                window.update()
                assert [e[3] for e in events if e[0] == "down"] == [button]*count, events
                if args[0] == "scroll":
                    # A burst must deliver every complete tick to the same
                    # point, including the final release in each direction.
                    assert [(kind, pos, num) for kind, pos, _, num in events] == [
                        ("down", end, button), ("up", end, button)] * count, events
                    assert not keyboard.buttons()
                assert window.winfo_pointerxy() == end
            check_chords(send)
            check_text(send)
            hide_drag_source(send)
            for action in ("press", "click", "text"):
                close_target(send, action)
            # These interruptions use separate clients. The bridge probes
            # the released device without reserving it for the next probe.
            run(send, "--no-cursor", "wait", 0)
            for how in ("user", "cancel", "once"):
                interrupt_keys(how)
                assert send("--no-cursor", "wait", "1")["status"] == "ok"
            for how in ("takeover", "cancel"):
                interrupt(how, script=True)
                assert send("--no-cursor", "wait", "1")["status"] == "ok"
            for how in ("takeover", "cancel", "layout"):
                interrupt(how)
                assert send("--no-cursor", "wait", "1")["status"] == "ok"
            # In the split layout, all listed vertices are on-screen. The
            # 4 ms leg crosses a gap without any intermediate input samples.
            previous = window.winfo_pointerxy()
            events.clear()
            bad = send("stroke", "--duration-ms", "8", "800", "790",
                       "880", "800", "1200", "620")
            window.update()
            assert "gap" in bad["error"] and not events and window.winfo_pointerxy() == previous, bad
            right = next(d for d in send("list-displays")["data"]["displays"]
                         if d["origin"] == [900, 40])
            local = send("--display", right["id"], "stroke", "--duration-ms", "100",
                         "30", "80", "100", "80", "100", "120")
            window.update()
            assert local["status"] == "ok", local
            assert events[0][:2] == ("down", (930, 120)), events
            assert events[-1][:2] == ("up", (1000, 160)), events
            assert window.winfo_pointerxy() == (1000, 160)
            print("display gap and local coordinates verified", flush=True)
    keyboard.close(keyboard.display)
    window.destroy()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="cyberhand-gestures-") as home:
        exercise(str(Path(sys.argv[1]).resolve()), environment(home))
