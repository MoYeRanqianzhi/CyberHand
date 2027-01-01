"""Exercise the floating editor, replies, pinned sessions and background wake.

The CLI sends every gesture. The observer never focuses Harness.
The isolated selection fixture grants focus only to its own source window.
Use a private Xvfb or an idle Windows desktop with no other
Harness instance. All requests go to a disposable loopback service.
"""
import argparse
import base64
from contextlib import ExitStack
import ctypes as c
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import math
import os
from pathlib import Path
from queue import Empty, Queue
import re
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import time
import uuid
import wave

from benchmark import log, observe_idle, resources
from resident import connection, environment, flags, service
from title_peer import serve_title


# Logical editor coordinates. True means the desktop below the glass
# should receive the pointer, including at the resting attachment slot.
MARGINS = [(12, 60, True), (37, 33, True), (311, 19, True), (585, 87, True),
           (611, 60, True), (114, 104, True), (311, 60, False)]


def until(predicate, message, timeout=12, *, interval=.002):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if result := predicate():
            return result
        time.sleep(interval)
    raise TimeoutError(message)


class Windows:
    """Abort before any input if the user is using another application."""

    def __init__(self):
        import psutil
        assert not any((p.info["name"] or "").lower() == "cyberhand-harness.exe"
                       for p in psutil.process_iter(["name"])), "another Harness is running"
        self.user = c.windll.user32
        self.user.GetForegroundWindow.restype = c.c_void_p
        self.user.FindWindowW.argtypes = [c.c_wchar_p, c.c_wchar_p]
        self.user.FindWindowW.restype = c.c_void_p
        self.user.GetAsyncKeyState.restype = c.c_short
        self.last = self.input_time()
        assert (c.windll.kernel32.GetTickCount() - self.last) % 2**32 >= 5000, "desktop in use"
        self.baseline = self.foreground()
        assert self.baseline, "need a foreground window"

    def foreground(self):
        return self.user.GetForegroundWindow()

    def input_time(self):
        last = (c.c_uint32 * 2)(8, 0)
        assert self.user.GetLastInputInfo(c.byref(last))
        return last[1]

    def check_idle(self):
        # Focus alone cannot detect someone returning to the same app
        # while the test waits for a model reply or measures idle time.
        assert self.input_time() == self.last, "unexpected desktop input"
        assert not any(self.user.GetAsyncKeyState(i) < 0 for i in range(1, 255)), "key held"

    def visible(self, pid, title):
        hwnd = self.user.FindWindowW(None, title)
        if not hwnd:
            return False
        handle = c.c_void_p(hwnd)
        owner = c.c_uint32()
        self.user.GetWindowThreadProcessId(handle, c.byref(owner))
        return owner.value == pid and self.user.IsWindowVisible(handle) and hwnd

    def focused(self, pid, title):
        return self.visible(pid, title) == self.foreground()

    @staticmethod
    def check_glass(hwnd):
        """Ask Windows which process owns each point without clicking other apps."""
        from ctypes import wintypes as w
        user = c.windll.user32
        user.SetThreadDpiAwarenessContext.restype = user.WindowFromPoint.restype = w.HWND
        # Ensure negative origins and mixed monitor scales are measured
        # in the same physical desktop pixels as the editor's region.
        previous = user.SetThreadDpiAwarenessContext(c.c_void_p(-4))
        assert previous
        try:
            rect = w.RECT()
            assert hwnd and user.GetWindowRect(w.HWND(hwnd), c.byref(rect))
            scale = user.GetDpiForWindow(w.HWND(hwnd)) / 96
            assert scale and abs(rect.right - rect.left - 624 * scale) <= 1
            for x, y, through in MARGINS:
                pt = w.POINT(rect.left + round(x * scale), rect.top + round(y * scale))
                target = user.WindowFromPoint(pt)
                # A private desktop without a shell may have no window
                # beneath this pixel. The center must still hit the editor.
                assert (target != hwnd) == through, (x, y, target, hwnd)
        finally:
            assert user.SetThreadDpiAwarenessContext(c.c_void_p(previous))

    def request_exit(self, process):
        # Only on a failed check, ask this child's hidden tray owner to
        # quit without sending keys to a possibly unrelated foreground app.
        if process.poll() is not None:
            return

        @c.WINFUNCTYPE(c.c_int, c.c_void_p, c.c_void_p)
        def notify(hwnd, _):
            handle = c.c_void_p(hwnd)
            pid, name = c.c_uint32(), c.create_unicode_buffer(128)
            self.user.GetWindowThreadProcessId(handle, c.byref(pid))
            if pid.value == process.pid and self.user.GetClassNameW(handle, name, len(name)):
                if name.value.startswith("CyberHand.Harness.") and process.poll() is None:
                    self.user.PostMessageW(handle, 0x0010, 0, 0)  # WM_CLOSE
                    return 0
            return 1

        self.user.EnumWindows(notify, 0)
        try:
            process.wait(timeout=3)
        except subprocess.TimeoutExpired:
            print(f"Check the test window for PID {process.pid} before retrying", file=sys.stderr)


class Xvfb:
    """Refuse an ordinary display even when the test flag was supplied."""

    def __init__(self):
        display = os.environ["DISPLAY"].split(".")[0]
        assert display.startswith(":") and display[1:].isdigit()
        pid = int(Path(f"/tmp/.X{display[1:]}-lock").read_text())
        assert Path(f"/proc/{pid}/exe").resolve().name == "Xvfb"
        self.lib = x = c.CDLL("libX11.so.6")
        x.XOpenDisplay.restype = c.c_void_p
        self.display = c.c_void_p(x.XOpenDisplay(None))
        assert self.display
        # A question can close between reading focus and querying its
        # title. Use the synchronous status from each Xlib query below
        # instead of letting BadWindow terminate the observer mid-cleanup.
        self.on_error = c.CFUNCTYPE(c.c_int, c.c_void_p, c.c_void_p)(lambda *_: 0)
        x.XSetErrorHandler(self.on_error)
        x.XInternAtom.restype = c.c_ulong
        self.pid = c.c_ulong(x.XInternAtom(self.display, b"_NET_WM_PID", 0))
        self.baseline = self.foreground()

    def foreground(self):
        window, mode = c.c_ulong(), c.c_int()
        assert self.lib.XGetInputFocus(self.display, c.byref(window), c.byref(mode))
        return window.value

    def editor(self):
        """Measure the editor on this private display. Only the CLI clicks."""
        window = c.c_ulong(self.foreground())
        root = c.c_ulong()
        x, y, width, height, border, depth = (c.c_int() for _ in range(6))
        assert self.lib.XGetGeometry(self.display, window, c.byref(root),
                                    c.byref(x), c.byref(y), c.byref(width),
                                    c.byref(height), c.byref(border), c.byref(depth))
        return x.value, y.value, width.value, height.value / 128

    def action_center(self):
        x, y, width, scale = self.editor()
        assert abs(width - 624 * scale) <= 1
        return str(x + width - round(65 * scale)), str(y + round(60 * scale))

    def browser_viewers(self):
        """Read top-level X titles without focusing the application."""
        x, d = self.lib, self.display
        root, parent = c.c_ulong(), c.c_ulong()
        children = c.POINTER(c.c_ulong)()
        count = c.c_uint()
        assert x.XQueryTree(d, x.XDefaultRootWindow(d), c.byref(root), c.byref(parent),
                            c.byref(children), c.byref(count))
        # Chromium publishes the UTF-8 title in _NET_WM_NAME even when
        # its legacy WM_NAME is absent. A window may vanish mid-query.
        title = c.c_ulong(x.XInternAtom(d, b"_NET_WM_NAME", False))
        names = []
        try:
            for i in range(count.value):
                kind, size, length, left = c.c_ulong(), c.c_int(), c.c_ulong(), c.c_ulong()
                value = c.c_void_p()
                status = x.XGetWindowProperty(
                    d, c.c_ulong(children[i]), title, 0, 256, False, 0, c.byref(kind),
                    c.byref(size), c.byref(length), c.byref(left), c.byref(value))
                if value:
                    try:
                        if not status and size.value == 8:
                            name = c.string_at(value, length.value)
                            if b"Browser review" in name:
                                names.append(name)
                    finally:
                        x.XFree(value)
        finally:
            x.XFree(children)
        return names

    def selection(self, receiver, text, kind=b"UTF8_STRING", returned_type=None):
        """Serve PRIMARY from this test application's own window on Xvfb."""
        x, d = self.lib, self.display
        x.XSetSelectionOwner(d, 1, receiver, 0)
        x.XSetInputFocus(d, receiver, 1, 0)
        x.XSync(d, False)
        assert self.foreground() == receiver.value
        self.baseline = receiver.value

        def serve():
            # XSelectionRequestEvent and XSelectionEvent are Xlib records,
            # with one native word per field in the event union.
            event = (c.c_long * 24)()
            if not x.XCheckTypedWindowEvent(d, receiver, 30, c.byref(event)):
                return False
            requestor, selection, target, prop, stamp = event[5:10]
            assert selection == 1 and target == x.XInternAtom(d, kind, 0)
            payload = text.encode("utf-8")
            actual = x.XInternAtom(d, returned_type, 0) if returned_type else target
            x.XChangeProperty(d, requestor, prop, actual, 8, 0, payload, len(payload))
            reply = (c.c_long * 24)(31, 0, 1, 0, requestor, selection, target, prop, stamp)
            assert x.XSendEvent(d, requestor, False, 0, c.byref(reply))
            x.XFlush(d)
            return True
        return serve

    def receiver(self, alpha=False):
        """A separate X client under the glass records actual button events."""
        x, d = self.lib, self.display
        x.XDefaultRootWindow.restype = x.XCreateSimpleWindow.restype = c.c_ulong
        root = c.c_ulong(x.XDefaultRootWindow(d))
        window = c.c_ulong(x.XCreateSimpleWindow(
            d, root, 0, 0, x.XDisplayWidth(d, 0), x.XDisplayHeight(d, 0), 0, 0, 0))
        assert window.value
        x.XSelectInput(d, window, 4)  # ButtonPressMask
        x.XMapWindow(d, window)
        x.XLowerWindow(d, window)
        if alpha:
            # An owner tells the application to leave shadow pixels in
            # the composited surface. No pixel compositor is needed to
            # test the independent input region on this private server.
            atom = c.c_ulong(x.XInternAtom(d, b"_NET_WM_CM_S0", 0))
            assert not x.XGetSelectionOwner(d, atom)
            x.XSetSelectionOwner(d, atom, window, 0)
            assert x.XGetSelectionOwner(d, atom) == window.value
        x.XSync(d, False)
        return window

    def check_glass(self, receiver, send, points, width=624, center=None):
        def layout():
            left, top, physical, scale = self.editor()
            if abs(physical - width * scale) <= 1:
                return left, top, scale

        left, top, scale = until(layout, "editor did not finish resizing")
        if center is not None:
            # The native resize must already include the position. A
            # second move would retarget the first click by 104 pixels.
            assert abs(left + round(width * scale) // 2 - center) <= 1, (left, width, center)
        event = (c.c_long * 24)()  # XEvent
        for x, y, through in points:
            px, py = left + round(scale * x), top + round(scale * y)

            def ready():
                # Layout and thumbnail removal take effect on the next
                # paint. Wait for the X server to see that region before
                # issuing exactly one click, even on a software adapter.
                root = c.c_ulong(self.lib.XDefaultRootWindow(self.display))
                child = c.c_ulong()
                assert self.lib.XTranslateCoordinates(self.display, root, root, px, py,
                                                      c.byref(c.c_int()), c.byref(c.c_int()),
                                                      c.byref(child))
                return child.value == (receiver.value if through else self.foreground())

            until(ready, f"unexpected glass outline at {x}, {y}", timeout=3)
            receipt = send("--no-cursor", "click", str(px), str(py))
            assert receipt["status"] == "ok", (x, y, receipt)
            self.lib.XSync(self.display, False)
            received = self.lib.XCheckWindowEvent(self.display, receiver, 4, c.byref(event))
            assert bool(received) == through, (x, y, "underlying window received", received)

    def focused(self, pid, title):
        hwnd = self.foreground()
        if hwnd <= 1 or hwnd == self.baseline:
            return False
        return self.owned(hwnd, pid, title)

    def owned(self, hwnd, pid, title):
        # A second launch must recall the original process. A window
        # title alone cannot distinguish two instances of the editor.
        kind, size, count, left = c.c_ulong(), c.c_int(), c.c_ulong(), c.c_ulong()
        value = c.POINTER(c.c_ulong)()
        status = self.lib.XGetWindowProperty(
            self.display, c.c_ulong(hwnd), self.pid, 0, 1, False, 6,  # XA_CARDINAL
            c.byref(kind), c.byref(size), c.byref(count), c.byref(left), c.byref(value))
        try:
            if status or kind.value != 6 or size.value != 32 or count.value != 1 or value[0] != pid:
                return False
        finally:
            if value:
                self.lib.XFree(value)
        name = c.c_char_p()
        if not self.lib.XFetchName(self.display, c.c_ulong(hwnd), c.byref(name)):
            return False
        try:
            return name.value == title.encode()
        finally:
            self.lib.XFree(name)

    def commands(self, pid, height):
        """Find the editor's non-activating picker at a given logical height."""
        x, d = self.lib, self.display
        root, parent = c.c_ulong(), c.c_ulong()
        children = c.POINTER(c.c_ulong)()
        count = c.c_uint()
        scale = self.editor()[3]
        assert x.XQueryTree(d, x.XDefaultRootWindow(d), c.byref(root), c.byref(parent),
                            c.byref(children), c.byref(count))
        try:
            for i in reversed(range(count.value)):
                hwnd = children[i]
                if not self.owned(hwnd, pid, "CyberHand commands"):
                    continue
                # The picker can disappear between the title and geometry
                # replies. Ignore an obsolete ID and observe the next paint.
                fields = [c.c_int() for _ in range(6)]
                if x.XGetGeometry(d, c.c_ulong(hwnd), c.byref(root),
                                  *(c.byref(field) for field in fields)):
                    if abs(fields[3].value - height * scale) > 1:
                        continue
                    # XQueryTree also reports unmapped windows. The child
                    # must be visible at its center before its first paint
                    # counts. Otherwise first-use driver work is charged
                    # to the key following the slash, or missed entirely.
                    px = fields[0].value + fields[2].value // 2
                    py = fields[1].value + fields[3].value // 2
                    child = c.c_ulong()
                    if x.XTranslateCoordinates(d, root, root, px, py, c.byref(c.c_int()),
                                               c.byref(c.c_int()), c.byref(child)) and child.value == hwnd:
                        return hwnd
        finally:
            x.XFree(children)

    def command_pixels(self, send, hwnd, top, height):
        """Compare the same visible strip after an edit with unchanged geometry."""
        # Use actual window coordinates. The facing edge can change sides
        # on a short display. Skip the side shadows and the scroll thumb.
        fields = [c.c_int() for _ in range(6)]
        assert self.lib.XGetGeometry(self.display, c.c_ulong(hwnd), c.byref(c.c_ulong()),
                                     *(c.byref(field) for field in fields))
        scale = self.editor()[3]
        margin = round(22 * scale)
        region = (fields[0].value + margin, fields[1].value + round(top * scale),
                  fields[2].value - 2 * margin, round(height * scale))
        result = send("--no-cursor", "screenshot", "--region", *map(str, region), "--base64")
        assert result["status"] == "ok"
        return result["jpeg_base64"]


class Exchange:
    """Hold a loopback inference open until the desktop test answers it.

    The real client can disconnect during an interrupt. Check that socket
    directly instead of inferring cancellation from a fast UI transition.
    """

    def __init__(self, payload):
        self.payload = payload
        self.text = json.dumps(payload["messages"])
        self.reply = Queue()
        self.closed = threading.Event()

    def serve(self, handler):
        handler.server.pending.put(self)
        response = self.reply.get(timeout=30)
        if response is None:
            handler.connection.settimeout(10)
            try:
                assert not handler.connection.recv(1)
            except ConnectionResetError:
                pass
            self.closed.set()
        else:
            handler.respond(response)

    def cancel(self):
        self.reply.put(None)
        assert self.closed.wait(12), "client kept the cancelled model request open"

    def call(self, name, *, reported_tier=None, **args):
        tool = dict(type="function", id=uuid.uuid4().hex,
                    function=dict(name=name, arguments=json.dumps(args)))
        self.reply.put({**({"service_tier": reported_tier} if reported_tier else {}),
                        "choices": [{"finish_reason": "tool_calls",
                                    "message": {"tool_calls": [tool]}}],
                        "usage": {"prompt_tokens": 18000, "completion_tokens": 50}})

    def finish(self, message):
        self.call("handoff", completed=True, text=message)

    def recordings(self):
        return [base64.b64decode(part["input_audio"]["data"], validate=True)
                for m in self.payload["messages"] if isinstance(m.get("content"), list)
                for part in m["content"] if part["type"] == "input_audio"]

    def summarize(self, message):
        assert not self.payload.get("tools"), "unexpected agent request during compaction"
        self.reply.put({"choices": [{"finish_reason": "stop", "message": {"content": message}}]})


class Question(BaseHTTPRequestHandler):
    """Exercise the journal across a restart, then hand requests to the test."""

    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/stream":
            return self.stream_audio()
        # Reject every upgrade before the microphone can open. The next
        # handshake proves the resident listener survived a closed editor.
        assert self.path == "/v1/wake" and self.headers["Upgrade"].lower() == "websocket"
        self.server.wake_attempts.append(time.monotonic())
        self.send_response(503)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def audio_socket(self):
        # Loopback fixture for the actual desktop client. Only accept the
        # short, masked and unfragmented frames in the microphone protocol.
        self.connection.settimeout(10)
        assert self.headers["Authorization"] == "Bearer loopback"
        seed = self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        self.protocol_version = "HTTP/1.1"
        self.send_response(101)
        self.send_header("Connection", "Upgrade")
        self.send_header("Upgrade", "websocket")
        self.send_header("Sec-WebSocket-Accept", base64.b64encode(hashlib.sha1(seed.encode()).digest()).decode())
        self.end_headers()
        self.close_connection = True

        def frame():
            head = self.rfile.read(2)
            if not head:
                return None, None
            tag, length = head
            assert tag in (129, 130) and 128 <= length <= 254
            length = length & 127
            if length == 126:
                length, = struct.unpack(">H", self.rfile.read(2))
            mask = self.rfile.read(4)
            assert length <= 1280
            return tag, bytes(b ^ mask[i % 4] for i, b in enumerate(self.rfile.read(length)))

        return frame

    def stream_audio(self):
        frame = self.audio_socket()

        def send(event, text):
            data = json.dumps(dict(type=event, text=text)).encode()
            self.wfile.write(bytes([129, len(data)]) + data)

        tag, data = frame()
        assert tag == 129 and json.loads(data) == dict(type="start", format="pcm_s16le",
                                                     sample_rate=16000, channels=1)
        total = 0
        while True:
            tag, data = frame()
            if tag is None:
                self.server.streaming.put("cancelled")
                return
            if tag == 129:
                assert total and json.loads(data) == dict(type="end")
                send("final", "spoken")
                self.server.streaming.put("final")
                return
            assert data and len(data) % 2 == 0
            total += len(data)
            if total == 1280:
                send("partial", "mistake")
            if total == 2560:
                send("partial", "corrected")
                self.server.streaming.put("partial")

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/transcribe":
            assert b"RIFF" in body and b"WAVE" in body and b"draft" not in body
            self.server.transcribed.set()
            return self.respond({"text": "inserted"})
        payload = json.loads(body)
        if serve_title(self, payload):
            return
        if self.path == "/v1/audio/speech":
            assert payload["input"] == "Read the original"
            self.server.narrations.append(payload["input"])
            pcm = self.server.pcm
            self.send_response(200)
            self.send_header("Content-Type", "audio/pcm")
            self.send_header("Content-Length", str(len(pcm)))
            self.end_headers()
            self.wfile.write(pcm)
            return
        if self.path == "/v1/responses":
            self.server.responses.put(payload)
            call = dict(type="function_call", call_id=uuid.uuid4().hex, name="handoff",
                        arguments=json.dumps(dict(completed=True, text="effort checked")))
            return self.respond(dict(status="completed", output=[call]))
        # Only the in-flight switch test changes this pair. Keep checking
        # both fields at the HTTP boundary, even for the request after a
        # switch back to the saved selection.
        model, effort = getattr(self.server, "expected_profile", ("test", "high"))
        assert self.path == "/v1/chat/completions" and payload["model"] == model
        assert payload.get("reasoning_effort") == effort
        if hasattr(self.server, "pending"):
            return Exchange(payload).serve(self)
        tools = {entry["function"]["name"] for entry in payload["tools"]}
        assert "show" in tools and "shell" not in tools and "speak" not in tools
        messages = payload["messages"]
        text = json.dumps(messages)
        guide = "builtin://cyberhand-harness/"
        assert text.count(guide + "SKILL.md") == 1
        number = len(self.server.requests)
        if number == 0:
            assert "first-draft" in text and "CYBERHAND_HARNESS_EXE" not in text
            name, args = "read", {"path": guide + "references/editor.md"}
        elif number == 1:
            assert "CYBERHAND_HARNESS_EXE" in text
            assert "first-draft" in text
            name = "show"
            args = dict(title="Inventory", text="Select the item", options=["A", "B"], wait_for_reply=True)
        elif number in (2, 3):
            # A fresh observation can follow the tool receipt. Match its
            # actual call id rather than assuming the receipt comes last.
            answer = next(json.loads(m["content"]) for m in messages
                          if m["role"] == "tool" and m["tool_call_id"] == str(number - 1))
            if number == 2:
                assert answer == {"status": "answered", "choice": 1, "answer": "B"}, answer
                name = "show"
                args = dict(title="New chat", text="Which command starts a chat?",
                            options=["/status", "/resume"], wait_for_reply=True)
            else:
                assert answer == {"status": "answered", "answer": "/new"}, answer
                name, args = "handoff", dict(completed=True, text="confirmed-item-B")
        else:
            assert number == 4 and "confirmed-item-B" in text and "after-restart" in text
            name, args = "handoff", dict(completed=True, text="verified-restart")
        self.server.requests.append(name)
        call = dict(type="function", id=str(number),
                    function=dict(name=name, arguments=json.dumps(args)))
        self.respond({"choices": [{"finish_reason": "tool_calls",
                                   "message": {"tool_calls": [call]}}]})

    def respond(self, response):
        result = json.dumps(response).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(result)))
        self.end_headers()
        self.wfile.write(result)


def exercise_run(control, pending):
    """Cancel a workflow question, then a whole script, in the real editor."""
    def question(text):
        def ready():
            if control("status")["waiting_for_reply"]:
                card = control("question")
                if card["text"] == text:
                    return card["id"]
        return until(ready, "missing question " + text)

    def result():
        turn = pending.get(timeout=12)
        data = next(json.loads(m["content"]) for m in reversed(turn.payload["messages"])
                    if m["role"] == "tool")
        assert data["tool"] == "run" and not control("tasks")["tasks"], data
        return turn, data

    control("send", "Exercise workflow cancellation")
    turn = pending.get(timeout=12)
    turn.call("run", code="""
        const decision = workflow(async w => {
            const first = await w.agent({task:"decide"})
            return await w.agent({task:first.message})
        })
        const card = workflow(async w => w.tools.show({text:"First",wait_for_reply:true}))
        if ((await decision.wait()).message === "change") await card.stop()
        return (await tools.show({text:"Replacement",wait_for_reply:true})).answer
    """)
    child = pending.get(timeout=12)
    first = question("First")
    tasks = control("tasks")["tasks"]
    parent, = [t for t in tasks if t["tool"] == "run"]
    worker, = [t for t in tasks if t["tool"] == "subagent"]
    assert worker["parent"] == parent["id"] and not parent["background"]
    child.finish("review the question")
    review = pending.get(timeout=12)
    assert "review the question" in review.text and control("question")["id"] == first
    review.finish("change")
    second = question("Replacement")
    assert second != first
    control("answer", first, "late", error="stale_question")
    control("answer", second, "received")
    turn, data = result()
    assert data["result"] == "received" and data["id"] == parent["id"], data
    turn.call("run", code='return await tools.show({text:"Stop me",wait_for_reply:true})')
    question("Stop me")
    script, = control("tasks")["tasks"]
    control("stop", script["id"])
    turn, data = result()
    assert data["status"] == "cancelled" and data["id"] == script["id"], data
    control("question", error="no_question")
    assert not control("status")["waiting_for_reply"]
    turn.finish("stopped only the script")
    log(run="workflow stop, question replacement, task tree and individual stop")


def exercise_browser(control, desk, pending, root, enter, gesture, focused, settled):
    """Use the editor's Tasks palette and the remote API on one paused script."""
    (root / "browser.json").write_text(json.dumps({
        "presets": {"reader": {"executable": os.environ["CH_TEST_BROWSER"]}}
    }))
    control("send", "Pause a browser and inspect it")
    pending.get(timeout=12).call("run", code="""
        await browser.open({preset:"reader", url:"data:text/html,<title>Review target</title><input>"})
        await page.pause()
        return await page.title()
    """)

    def task():
        browsers = control("tasks")["browsers"]
        assert len(browsers) <= 1
        return browsers[0] if browsers else {}

    def paused():
        row = task()
        if row.get("debug", {}).get("paused"):
            return row
        if not pending.empty():
            raise AssertionError(pending.get().payload["messages"][-1])

    first = until(paused, "browser did not pause", 30)
    target = first["id"]
    assert first["controller"].startswith(control("status")["browser_controller"])
    assert first["preset"] == "reader" and first["review"] == "closed"
    assert "Review target" not in json.dumps(first)
    control("browser-show", str(uuid.uuid4()), error="unknown_browser_review")
    control("browser-resume", target, "wrong", error="unknown_browser_pause")
    control("focus")
    until(focused, "editor could not focus while paused")
    enter("/tasks")
    # The active run precedes Resume and Step. Choose Step with real input.
    assert len(control("tasks")["tasks"]) == 1
    for key in ("down", "down", "enter"):
        gesture("press", key)
    first_id = first["debug"]["pauseId"]

    def stepped():
        row = paused()
        if row and row["debug"]["pauseId"] != first_id:
            return row

    second = until(stepped, "palette did not step the selected script")
    control("hide")
    control("browser-resume", target, first_id, error="unknown_browser_pause")
    control("browser-resume", target, second["debug"]["pauseId"])
    final = pending.get(timeout=12)
    assert "Review target" in final.text
    final.finish("Browser resumed")
    settled()

    def opened():
        row = task()
        assert row.get("review") != "failed", row
        return row.get("review") == "open" and len(desk.browser_viewers()) == 1

    # In idle state the session survives without a running tool. Its
    # first row now opens a viewer, leaving the original browser alive.
    control("focus")
    until(focused, "idle editor could not focus")
    enter("/tasks")
    gesture("press", "enter")
    until(opened, "private review window did not open", 30)
    control("browser-show", target)
    control("browser-show", target, "--close")
    until(lambda: task().get("review") == "closed" and not desk.browser_viewers(),
          "closing the viewer retired the target or left an extra window")
    control("hide")
    control("browser-show", target)
    until(opened, "remote control did not open the viewer", 30)
    control("stop", target)
    until(lambda: not task() and not desk.browser_viewers(), "browser stop left the review window open")
    control("browser-show", target, error="unknown_browser_review")
    log(browser="pause, step, resume, idle dashboard and exact viewer shutdown")


def exercise_pipeline(control, pending, pid):
    """Fill one run's call budget with a list known only to a child."""
    control("send", "Check the items and review any exceptions")
    turn = pending.get(timeout=12)
    # One list, 3,640 checks and 455 conditional reviews are exactly
    # 4,096 calls. The script learns both the list and which items need
    # another pass from the child reports.
    count = 3640
    code = """
        const h = workflow(async w => {
            const list = await w.agent({task:"enumerate items"})
            const items = JSON.parse(list.message)
            const rows = await w.pipeline(items,
                n => w.agent({task:"verify-item-" + n}),
                async (report, i) => {
                    if (report.message === "review")
                        report = await w.agent({task:"recheck-item-" + items[i]})
                    if (report.status !== "done") throw Error(report.status)
                    return Number(report.message)
                })
            if (!rows.every((value, i) => value === i)) throw Error("out of order")
            return [rows.length, rows.reduce((sum, n) => sum + n, 0)]
        })
        return await h.wait()
    """
    before = resources(pid)
    start = time.monotonic()
    turn.call("run", code=code)
    first = pending.get(timeout=12)
    assert "enumerate items" in first.text
    first.finish(json.dumps(list(range(count))))

    # Hold all four default slots before replying in reverse. A serial
    # implementation would otherwise pass even with no concurrent work.
    initial = [pending.get(timeout=12) for _ in range(4)]
    checked, reviewed = set(), set()
    for i in range(4095):
        request = initial.pop() if initial else pending.get(timeout=12)
        if i % 64 == 0:
            tasks = control("tasks")["tasks"]
            parent, = [task for task in tasks if task["tool"] == "run"]
            children = [task for task in tasks if task["tool"] == "subagent"]
            assert 1 <= len(children) <= 4, tasks
            if i == 0:
                assert len(children) == 4, tasks
            assert all(task["parent"] == parent["id"] for task in children)
        match = re.search(r"(verify|recheck)-item-(\d+)", request.text)
        assert match, request.text[-384:]
        key = int(match[2])
        if match[1] == "verify":
            assert key < count and key not in checked
            checked.add(key)
            request.finish("review" if key % 8 == 0 else str(key))
        else:
            assert key in checked and key % 8 == 0 and key not in reviewed
            reviewed.add(key)
            request.finish(str(key))
    parent = pending.get(timeout=12)
    elapsed = time.monotonic() - start
    after = resources(pid)
    data = next(m["content"] for m in reversed(parent.payload["messages"]) if m["role"] == "tool")
    result = json.loads(data)
    assert len(checked) == count and len(reviewed) == 455
    assert result["calls"] == 4096 and result["result"] == [count, count * (count - 1) // 2], result
    assert not re.search(r"(verify|recheck)-item-\d+", parent.text)
    assert not control("tasks")["tasks"]
    parent.finish("checked")
    log(workflow_calls=result["calls"], checked=len(checked), reviewed=len(reviewed),
        receipt_bytes=len(data.encode()), elapsed_ms=round(elapsed * 1000, 3),
        cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3),
        before_mib=before["rss_mib"], after_mib=after["rss_mib"])


def command_navigation(pid, seconds, press, *, same_choices=False):
    """Alternate two selections or two filters with identical visible results."""
    keys = ("o", "backspace") if same_choices else ("down", "up")
    for rate in (30, 60):
        count = seconds * rate
        before = resources(pid)
        start = time.perf_counter()
        for i in range(count):
            press(keys[i % 2])
            # Pace from the same origin. Count delivered key presses,
            # not displayed frames, since slow renderers can coalesce.
            delay = start + (i + 1) / rate - time.perf_counter()
            if delay > 0:
                time.sleep(delay)
        elapsed = time.perf_counter() - start
        after = resources(pid)
        totals = {"filter_keys" if same_choices else "navigation_keys": count}
        log(**totals, keys_per_second=rate, elapsed_ms=round(elapsed * 1000, 3),
            cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3), rss_mib=after["rss_mib"])


def cancel_slow_input(path, desk, send, control, gesture, settled):
    """Hold a real file open until the editor has released its request.

    A Linux write lease blocks the reader in open(), even on a RAM disk.
    Use only on the private Xvfb fixture. Neither cancellation can depend
    on the file actually becoming readable, and neither consumes a chip.
    """
    import fcntl
    import signal

    if not hasattr(fcntl, "F_SETLEASE"):
        return
    previous = signal.signal(signal.SIGIO, signal.SIG_IGN)
    try:
        for with_mouse in (False, True):
            with path.open("r+b") as file:
                # A cancelled reader can briefly hold its newly released
                # file while closing it. Retry that race, but don't require
                # lease support from the filesystem used by the test host.
                def acquire():
                    try:
                        fcntl.fcntl(file, fcntl.F_SETLEASE, fcntl.F_WRLCK)
                    except BlockingIOError:
                        return False
                    return True

                try:
                    until(acquire, "previous reader did not release the attachment", timeout=3)
                except OSError as exc:
                    if isinstance(exc, TimeoutError):
                        raise
                    log(file_lease_unavailable=exc.errno)
                    return
                try:
                    gesture("press", "enter")
                    until(lambda: control("status")["can_cancel_input"], "no cancel action")
                    # A reader requests a downgrade to F_RDLCK. The
                    # actual open still waits for us to release the lease.
                    until(lambda: fcntl.fcntl(file, fcntl.F_GETLEASE) != fcntl.F_WRLCK,
                          "worker never attempted to open the leased attachment")
                    if with_mouse:
                        assert send("--no-cursor", "click", *desk.action_center())["status"] == "ok"
                    else:
                        gesture("press", "esc")
                    settled()
                    info = control("status")
                    assert not info["can_cancel_input"] and info["attachments"] == 2
                finally:
                    fcntl.fcntl(file, fcntl.F_SETLEASE, fcntl.F_UNLCK)
        log(cancel_input="Esc and pointer released a blocked open, both attachments preserved")
    finally:
        signal.signal(signal.SIGIO, previous)


def exercise_provider_tiers(app, desk, send):
    """Drive the real settings page on the isolated X11 display."""
    assert isinstance(desk, Xvfb)
    with tempfile.TemporaryDirectory(prefix="cyberhand-tiers-") as home:
        # Keep both the model catalog and the click geometry independent
        # of the user's locale, selected deployment and window scaling.
        env = dict(environment(home), HOME=home, USERPROFILE=home,
                   WINIT_X11_SCALE_FACTOR="1", LC_ALL="C.UTF-8")
        path = Path(home) / "models.json"
        original = {"id": "original"}
        path.write_text(json.dumps({"providers": {"lab": {
            "base_url": "http://127.0.0.1:9/v1", "api": "openai-responses",
            "models": [original]}}}))
        proc = subprocess.Popen([app, "providers"], env=env)

        def focused():
            return any(desk.focused(proc.pid, "CyberHand   " + title)
                       for title in ("Model settings", "模型配置"))

        def action(*args):
            assert proc.poll() is None and focused(), "settings lost focus"
            receipt = send("--no-cursor", *args)
            if args == ("press", "ctrl+w") and receipt.get("error_code") == "focus_changed":
                return
            assert receipt["status"] == "ok", receipt

        try:
            until(focused, "standalone provider window did not open", 30)
            left, top, width, scale = desk.editor()
            assert (width, round(scale * 128)) == (1040, 718), "use a 1600x900 Xvfb display"

            def last_item(x, y):
                action("click", str(left + x), str(top + y))
                action("press", "up")
                action("press", "enter")

            # Deliberately avoid any wait for an intermediate paint. Ctrl+N
            # changes the form, each custom editor replaces its own selector,
            # and the first menu can cover the following click until redraw.
            action("press", "ctrl+n")
            action("text", "second")
            last_item(410, 463)
            action("text", "deep-custom")
            last_item(410, 538)
            action("text", "turbo-9")
            action("click", str(left + 580), str(top + 463))
            action("click", str(left + 580), str(top + 538))
            last_item(815, 538)
            last_item(815, 463)
            action("press", "ctrl+s")

            def saved_models():
                rows = json.loads(path.read_text())["providers"]["lab"]["models"]
                return rows if len(rows) == 2 else None

            models = until(saved_models, "rapid tier edits did not save", interval=.02)
            assert models[0] == original
            saved = models[1]
            assert saved["id"] == "second"
            assert saved["efforts"] == [saved["default_effort"]] == ["deep-custom"]
            assert saved["speeds"] == [saved["default_speed"]] == ["turbo-9"]
            action("press", "ctrl+w")
            assert proc.wait(timeout=10) == 0
            log(providers="independent drafts and rapid speed to effort menu changes")
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=10)


def exercise(app, env, server, desk, send, samples, idle, cleanup, virtual_mic, expect_reuse,
             cold_commands, navigation):
    root = Path(env["CYBERHAND_HOME"])
    settings = root / "app.jsonc"
    # No enabled flag means no connections, even across a restart.
    detector = dict(url=f"ws://127.0.0.1:{server.server_port}/v1/wake", keywords=["Example"])
    profile = dict(attach=None, microphone=f"missing-{uuid.uuid4()}", voice_wake=detector)
    settings.write_text("// keep this comment\n" + json.dumps(profile, indent=2))
    (root / "models.json").write_text(json.dumps({"providers": {"local": {
        "base_url": f"http://127.0.0.1:{server.server_port}/v1",
        "models": [{"id": model, "efforts": ["low", "high"],
                    **({"speeds": ["standard", "fast", "ultrafast"]} if model == "other" else {})}
                   for model in ("test", "other")]}}}))
    (root / "config.json").write_text('{"agent":{"model":"local/test","shell":false}}')
    title, card = "CyberHand Harness", "CyberHand show"

    def control(*args, error=None, starting=False):
        result = subprocess.run([app, *args], env=env, capture_output=True,
                                creationflags=flags, timeout=15)
        reply = json.loads(result.stdout)
        if starting and reply.get("error") == "not_running":
            return None
        assert (result.returncode == 0) == (error is None), (args, reply)
        assert reply.get("error") == error, (args, reply)
        assert not any(secret in str(reply) for secret in [
            "first-draft", "after-restart", "confirmed-item-B", "Example",
            profile["microphone"], detector["url"], str(root)])
        return reply

    def pin():
        saved = settings.read_text()
        assert "// keep this comment" in saved
        return str(uuid.UUID(json.loads(saved.replace("// keep this comment", ""))["pinned_session"]))

    def switch(command):
        # Wait for the atomic replacement without constantly taking a
        # read handle. Python's Windows CRT would deny delete sharing.
        previous = settings.stat()
        enter(command)

        def changed():
            try:
                current = settings.stat()
                if (current.st_ino, current.st_mtime_ns) != (previous.st_ino, previous.st_mtime_ns):
                    return pin()
            except PermissionError:
                # A reader can briefly see the new name while the writer
                # still owns its temporary handle. Persistent locks fail.
                return None
        return until(changed, f"{command} did not update the configuration")

    def complete(count):
        def ready():
            # The first question cannot have been presented before the
            # pin was persisted. Poll only the open journal for completion.
            records = journal.read_bytes().splitlines(keepends=True)
            return sum(json.loads(line).get("role") == "done"
                       for line in records if line.endswith(b"\n")) == count
        journal = root / "agent" / "sessions" / (pin() + ".jsonl")
        until(ready, "missing completed request")

    def launch(*args):
        if isinstance(desk, Windows):
            desk.check_idle()
            assert restored(), "foreground changed before launch"
        child = subprocess.Popen([app, *args], cwd=app.parent, env=env, creationflags=flags,
                                 stdout=sys.stdout, stderr=sys.stderr)
        if isinstance(desk, Windows):
            cleanup.callback(desk.request_exit, child)
        return child

    def focused(name=title):
        assert proc.poll() is None, proc.returncode
        return desk.focused(proc.pid, name)

    def restored():
        hwnd = desk.foreground()
        return hwnd == desk.baseline or (isinstance(desk, Xvfb) and max(hwnd, desk.baseline) <= 1)

    def gesture(action, data, target=title, *, dismiss=False):
        assert proc.poll() is None, "Harness exited before input"
        if isinstance(desk, Windows):
            desk.check_idle()
        assert (restored() if target is None else focused(target)), "foreground changed"
        # Force key-up to arrive after the X11 window has unmapped. The
        # driver's hold guard releases early when dismissal changes focus.
        # Independently verify the focus change and the next key press.
        hold = dismiss and isinstance(desk, Xvfb)
        receipt = send("--no-cursor", action, data, *(["--duration-ms", "90"] if hold else []))
        if isinstance(desk, Windows):
            desk.last = desk.input_time()
        if hold and receipt.get("error_code") == "focus_changed":
            return
        assert receipt["status"] == "ok", receipt

    def enter(text):
        gesture("text", text)
        gesture("press", "enter")

    def wake():
        # Include the input guards, delivery and window setup. The clock
        # stops at verified focus, before any physical display scanout
        # that might still be pending. The sender is already connected.
        start = time.perf_counter_ns()
        gesture("press", "alt+x", None)
        until(focused, "wake did not focus the editor")
        return (time.perf_counter_ns() - start) / 1e6

    def hide(*, hold=False):
        gesture("press", "esc", dismiss=hold)
        until(restored, "previous application did not regain focus")

    def close():
        enter("/quit")
        assert proc.wait(timeout=12) == 0

    assert not control("status", error="not_running")["running"]
    if cold_commands:
        # A warm shader cache can conceal a second driver compilation
        # when opening the first popup. Keep the input connection warm
        # while giving each new process its own empty graphics cache.
        launches, slashes, cpu = [], [], []
        for index in range(samples):
            with tempfile.TemporaryDirectory(prefix="harness-cache-") as cache:
                env = dict(env, XDG_CACHE_HOME=cache, MESA_SHADER_CACHE_DIR=cache)
                start = time.perf_counter_ns()
                proc = launch()
                try:
                    until(focused, "cold editor did not acquire focus", 30)
                    launches.append((time.perf_counter_ns() - start) / 1e6)
                    time.sleep(.2)
                    if not index and idle:
                        log(phase="visible_editor")
                        observe_idle(proc.pid, idle, connected=False)
                    before = resources(proc.pid)
                    start = time.perf_counter_ns()
                    gesture("press", "/")
                    until(lambda: desk.commands(proc.pid, 432), "cold slash did not map",
                          interval=.0004)
                    slashes.append((time.perf_counter_ns() - start) / 1e6)
                    cpu.append(resources(proc.pid)["cpu_ms"] - before["cpu_ms"])
                    if not index and idle:
                        time.sleep(.2)
                        log(phase="visible_commands")
                        observe_idle(proc.pid, idle, connected=False)
                    gesture("press", "esc")
                    until(lambda: not desk.commands(proc.pid, 432), "cold menu stayed visible")
                    close()
                finally:
                    if proc.poll() is None:
                        proc.terminate()
                        proc.wait(timeout=10)

        def distribution(values):
            return dict(p50=round(statistics.median(values), 3),
                        p95=round(sorted(values)[math.ceil(.95 * len(values)) - 1], 3),
                        maximum=round(max(values), 3))

        log(samples=samples, cold_focus_ms=distribution(launches),
            first_slash_ms=distribution(slashes), first_slash_cpu_ms=distribution(cpu))
        return
    start = time.perf_counter_ns()
    proc = launch()
    if isinstance(desk, Windows):
        # The runner can itself be a background process. Windows may
        # allow the window to show but keep the previous app active.
        # A real wake shortcut can then request focus. Keep this extra
        # action out of the process-to-visible measurement.
        until(lambda: desk.visible(proc.pid, title), "first editor did not appear", 30)
        log(cold_visible_ms=round((time.perf_counter_ns() - start) / 1e6, 3), **resources(proc.pid))
        if not focused():
            log(activate_visible_ms=round(wake(), 3))
    else:
        until(focused, "first editor did not appear", 30)
        log(cold_focus_ms=round((time.perf_counter_ns() - start) / 1e6, 3), **resources(proc.pid))
        # A fresh X server can announce a keyboard change on the very
        # first injected key. Exercise a global shortcut before any text
        # or other keyboard input has had a chance to prime the listener.
        gesture("press", "alt+h")
        until(restored, "first Alt+H did not hide the editor")
        gesture("press", "alt+z", None)
        until(focused, "Alt+Z did not restore the hidden editor")
        receiver = desk.receiver()
        desk.check_glass(receiver, send, MARGINS)
        desk.lib.XDestroyWindow(desk.display, receiver)
    gesture("text", "first-draft")
    hide(hold=True)
    # All of these calls address the same resident process. A failed
    # reload must leave the draft and focus intact and be recoverable.
    status = control("status")
    assert status["pid"] == proc.pid and not status["visible"] and status["task"] == "idle"
    # Setting controls share the picker transaction. Neither changing an
    # unrelated value nor rejecting a gesture may discard the parked text.
    original = settings.read_text()
    assert control("shortcut", "wake")["bindings"]["wake"] == {"keys": ["Alt+X"], "interval_ms": 400}
    assert control("shortcuts")["bindings"]["snip"] is None
    assert not control("glass-cursor", "off", "--temporary")["glass_cursor"]
    assert settings.read_text() == original and control("reload")["glass_cursor"]
    assert not control("glass-cursor", "off")["glass_cursor"]
    assert not control("reload")["glass_cursor"]
    assert control("glass-cursor", "on")["glass_cursor"]
    assert control("status")["smooth_pointer"]
    assert not control("smooth-pointer", "off")["smooth_pointer"]
    assert control("smooth-pointer", "on", "--temporary")["smooth_pointer"]
    assert not control("reload")["smooth_pointer"]
    assert control("smooth-pointer", "on")["smooth_pointer"]
    control("shortcut", "unknown", "alt+k", error="invalid_shortcut")
    control("shortcut", "wake", "x", error="invalid_shortcut")
    control("shortcut", "wake", "alt+z", error="shortcut_conflict")
    assert control("status")["shortcuts"]["wake"] == "Alt+X"
    if isinstance(desk, Xvfb):
        control("shortcut", "wake", "alt+k", "alt+k", "--interval-ms", "1500")
        assert control("shortcut", "wake")["bindings"]["wake"]["interval_ms"] == 1500
        assert not control("reload")["visible"]
        gesture("press", "alt+k", None)
        assert not control("status")["visible"]
        gesture("press", "alt+k", None)
        until(focused, "double shortcut failed to wake the draft")
        hide()
        control("shortcut", "wake", "off", "--temporary")
        assert control("status")["shortcuts"]["wake"] is None
        assert control("reload")["shortcuts"]["wake"] == "Alt+K  →  Alt+K"
        assert control("shortcut", "wake", "default")["shortcuts"]["wake"] == "Alt+X"
        # An XKB group change need not modify any keymap rows. Switch
        # through a layout without Latin letters to exercise losing every
        # configured chord and to synchronize with the native grab thread.
        def group(index):
            assert desk.lib.XkbLockGroup(desk.display, 0x100, index)
            desk.lib.XSync(desk.display, False)

        subprocess.run(["setxkbmap", "-layout", "us,de,ru"], check=True)
        try:
            for index in (1, 0):
                group(2)
                until(lambda: "focus" in control("status")["shortcut_conflicts"],
                      "unavailable key remained bound")
                group(index)
                until(lambda: not control("status")["shortcut_conflicts"], "hotkeys did not return")
                gesture("press", "alt+y", None)
                assert not control("status")["visible"], "Alt+Y invoked Alt+Z on the old layout"
                gesture("press", "alt+z", None)
                until(focused, "Alt+Z did not follow the active layout")
                hide()
        finally:
            group(0)
            subprocess.run(["setxkbmap", "-layout", "us"], check=True)
        log(shortcuts="double tap, conflict, live XKB groups and recovery")
    assert restored() and not focused() and "keep this comment" in settings.read_text()
    assert "local/test" in control("model")["models"]
    assert control("model", "local/other", "--temporary")["model"] == "local/other"
    assert control("reload")["model"] == "local/test"
    assert control("effort")["efforts"] == ["low", "high"]
    assert control("effort", "high")["effort"] == "high"
    saved = settings.read_text()
    assert "keep this comment" in saved and "high" in saved
    assert control("effort", "low", "--temporary")["effort"] == "low"
    assert settings.read_text() == saved
    settings.write_text("{broken")
    control("reload", error="invalid_config")
    assert not control("status")["config_valid"]
    settings.write_text(saved)
    assert control("reload")["effort"] == "high"
    assert restored() and not focused()
    assert control("tasks")["tasks"] == []
    control("retry", error="cannot_continue")
    assert control("focus")["visible"]
    until(focused, "remote focus did not show the editor")
    if isinstance(desk, Xvfb):
        # Keep the draft while using the keyboard-only command line.
        # This profile's list is Default, Low, High with High selected.
        gesture("press", "ctrl+/")
        enter("effort")
        gesture("press", "up")
        gesture("press", "s")
        until(lambda: control("status")["effort"] == "low", "S did not apply a temporary level")
        assert settings.read_text() == saved
        gesture("press", "ctrl+/")
        enter("effort high")
        until(lambda: control("status")["effort"] == "high", "Enter did not restore high")
        assert "keep this comment" in settings.read_text()
        # The sample and the live stack have similar command names.
        gesture("press", "ctrl+/")
        enter("show")
        until(lambda: focused(card), "sample command did not open the local preview")
        assert control("status")["show_count"] == 0
        gesture("press", "alt+d", card)
        until(focused, "sample kept focus")
    assert not control("hide")["visible"]
    until(restored, "remote hide did not return focus")
    times = []
    for count in range(1, samples + 1):
        times.append(wake())
        if isinstance(desk, Windows):
            # Keep the editor visible past its first paint so the live
            # background sampler actually runs between hide requests.
            # Neither the dwell nor the probe is part of the wake time.
            desk.check_glass(desk.visible(proc.pid, title))
            time.sleep(.125)
        hide()
        if isinstance(desk, Windows) and count in (5, samples):
            import psutil
            memory = psutil.Process(proc.pid).memory_info()
            log(hidden_after_wakes=count, private_mib=round(memory.private / 2**20, 2),
                working_set_mib=round(memory.rss / 2**20, 2))
    log(samples=samples, wake_p50_ms=round(statistics.median(times), 3),
        wake_p95_ms=round(sorted(times)[math.ceil(.95 * samples) - 1], 3))
    if idle:
        time.sleep(.5)
        log(phase="hidden_after_use")
        observe_idle(proc.pid, idle, connected=False)
        # Exercise the shortcut after idle separately from a second launch.
        log(after_idle_wake_ms=round(wake(), 3), **resources(proc.pid))
        hide()
    # A second launch must focus the first process and preserve the draft.
    if isinstance(desk, Xvfb):
        # GTK launchers may spell :N as :N.0. Both the tray activation
        # and explicit control channel must find the original instance.
        explicit_screen = dict(env, DISPLAY=env["DISPLAY"].removesuffix(".0") + ".0")
        subprocess.run([app], env=explicit_screen, check=True, timeout=10)
        state = subprocess.check_output([app, "status"], env=explicit_screen, timeout=12)
        assert json.loads(state)["pid"] == proc.pid
    else:
        assert launch().wait(timeout=10) == 0
    until(focused, "second launch lost the editor")
    if isinstance(desk, Xvfb):
        # Simulate another X client taking focus on this unmanaged
        # display. Only the test application's own window can claim it.
        other = desk.receiver()

        def switch_away():
            desk.lib.XSetInputFocus(desk.display, other, 1, 0)
            desk.lib.XSync(desk.display, False)
            assert desk.foreground() == other.value

        switch_away()
        assert send("--no-cursor", "press", "alt+x")["status"] == "ok"
    else:
        gesture("press", "enter")
    until(lambda: focused(card), "question did not obtain focus")
    assert control("status")["waiting_for_reply"]
    assert control("reload")["reload_pending"]
    control("new", error="busy")
    assert focused(card)
    if isinstance(desk, Xvfb):
        switch_away()
        assert send("--no-cursor", "press", "alt+z")["status"] == "ok"
        until(focused, "Alt+Z must focus the editor even with a pending question")
        assert control("status")["waiting_for_reply"]
        assert not control("hide")["visible"]
        switch_away()
        desk.lib.XDestroyWindow(desk.display, other)
        desk.lib.XSync(desk.display, False)
        if not focused(card):
            assert control("shows")["show_index"] == 1
            until(lambda: focused(card), "lost question after closing the competing editor")
        log(unfocused_submit="ok", draft_commands="ok", temporary_effort="ok", question_focus="ok")
    gesture("press", "down", card)
    previous = desk.foreground()
    gesture("press", "enter", card, dismiss=True)
    until(lambda: desk.foreground() != previous and focused(card), "second question did not open")
    # The last row accepts free text. A slash command here must reach
    # the asking model verbatim without changing the editor's session.
    gesture("press", "up", card)
    gesture("text", "/new", card)
    # Hiding must keep the very same reply channel and the unsent
    # answer. Pressing D once, even before hiding, cannot cancel it.
    if isinstance(desk, Xvfb):
        ident = control("question")["id"]
        gesture("press", "alt+d", card)
        until(lambda: control("status")["confirming_skip"], "missing skip warning")
        gesture("press", "alt+h", card)
        until(lambda: not control("status")["show_visible"], "question remained visible")
        assert control("question")["id"] == ident
        assert not control("status")["confirming_skip"]
        assert send("--no-cursor", "press", "alt+h")["status"] == "ok"
        until(lambda: focused(card), "hidden question did not return")
        assert control("question")["id"] == ident
    gesture("press", "enter", card)
    complete(1)
    first = pin()
    until(restored, "question kept focus")
    until(lambda: not control("status")["active"], "worker did not release the session")
    assert control("usage")["metrics"]["effort"] == "high"
    entries = control("messages")["messages"]
    assert [row["preview"] for row in entries] == ["New chat", "Inventory"]
    message_id = entries[-1]["id"]
    original = control("messages", message_id)["message"]
    assert original["text"] == "Select the item" and original["options"] == ["A", "B"]
    assert control("messages", "--before", entries[0]["id"])["messages"] == entries[1:]
    assert "Select the item" not in str(control("status"))
    recent = control("sessions")
    assert first in recent["sessions"] and "session_titles" not in recent
    assert control("rename", "Quarterly review")["title"] == "Quarterly review"
    assert control("sessions", "--titles")["session_titles"][first] == "Quarterly review"
    fresh = control("new")["pinned_session"]
    assert first != fresh == pin()
    assert not control("messages")["messages"]
    control("messages", message_id, error="message_unavailable")
    assert control("messages", "--all-sessions")["messages"] == entries
    assert control("messages", message_id, "--all-sessions")["message"] == original
    if isinstance(desk, Xvfb):
        def click_card(x, y):
            assert focused(card)
            left, top, width, _ = desk.editor()
            scale = width / 456
            assert send("--no-cursor", "click", str(left + round(x * scale)),
                        str(top + round(y * scale)))["status"] == "ok"

        # The scope selector stays usable on an empty pin. Moving through
        # older questions must never reopen a reply or change that pin.
        control("shortcut", "attach", "default", "--temporary")
        control("messages", message_id, "--attach", error="message_unavailable")
        control("messages", "--timeline")
        until(focused, "empty timeline did not focus the editor")
        assert control("status")["timeline"] == "current"
        gesture("press", "tab")
        until(lambda: control("status")["timeline"] == "all", "missing cross-session timeline")
        gesture("press", "enter")
        until(lambda: focused(card), "newest card did not open")
        newest = entries[0]["id"]
        for key, expected in [("left", message_id), ("right", newest)]:
            gesture("press", key, card)
            until(lambda: control("status")["message_id"] == expected and focused(card),
                  f"{key} did not navigate the message history")
            assert not control("status")["waiting_for_reply"] and pin() == fresh
        gesture("press", "esc", card)
        until(lambda: control("status")["timeline"] == "all" and focused(), "lost timeline scope")
        # The floating controls stay above both short and tall messages.
        # A quoted past question is an attachment, never a new reply.
        gesture("press", "enter")
        until(lambda: focused(card), "selected history card did not reopen")
        for x, expected in [(39, message_id), (107, newest)]:
            click_card(x, 23)
            until(lambda: control("status")["message_id"] == expected and focused(card),
                  "floating arrow did not navigate")
        click_card(394, 23)
        until(lambda: control("status")["attachments"] == 1 and focused(), "quote did not attach")
        gesture("press", "ctrl+z")
        until(lambda: not control("status")["attachments"], "could not undo floating quote")
        control("messages", newest, "--open", "--all-sessions")
        until(lambda: focused(card), "missing history detail")
        click_card(73, 23)
        until(lambda: control("status")["timeline"] == "all" and focused(), "lost timeline on click")
        gesture("press", "tab")
        until(lambda: control("status")["timeline"] == "current", "did not return to the empty pin")
        gesture("press", "alt+shift+x")
        assert control("status")["attachments"] == 0
        gesture("press", "esc")
        gesture("text", "ac")
        gesture("press", "left")
        # The empty pin has no text history. A second Enter during the
        # scan or on the empty list must not send the draft underneath.
        before_history = list(server.requests)
        gesture("press", "ctrl+/")
        enter("history")
        gesture("press", "enter")
        assert not control("status")["active"] and server.requests == before_history
        gesture("press", "esc")
        gesture("press", "ctrl+/")
        enter("timeline")
        until(lambda: control("status")["timeline"] == "current", "draft command lost the timeline")
        gesture("press", "tab")
        until(lambda: control("status")["timeline"] == "all", "missing history while editing")
        gesture("press", "down")
        gesture("press", "alt+shift+x")
        until(lambda: control("status")["attachments"] == 1 and focused(), "timeline did not attach")
        assert control("status")["timeline"] is None and pin() == fresh
        control("messages", message_id, "--all-sessions", "--attach", error="not_attached")
        gesture("press", "ctrl+z")
        until(lambda: control("status")["attachments"] == 0, "quote did not undo in one edit")
        control("shortcut", "attach", "alt+shift+k", "--temporary")
        # Send immediately after the OS grants keyboard focus. The window
        # event queue may still be delivering FocusOut from the last card.
        for index in range(3):
            if index:
                gesture("press", "ctrl+z")
                until(lambda: not control("status")["attachments"], "shortcut quote did not undo")
            control("messages", message_id, "--open", "--all-sessions")
            until(lambda: focused(card), "missing old question")
            gesture("press", "alt+shift+k", card)
            until(lambda: control("status")["attachments"] == 1 and focused(), "custom shortcut failed")
        assert not control("status")["show_visible"] and not control("status")["active"]
        gesture("press", "ctrl+a")
        gesture("press", "backspace")
        control("shortcut", "attach", "off", "--temporary")
        control("hide-all")
        until(restored, "history retained focus after hiding")
    assert control("pin", first)["pinned_session"] == first == pin()
    assert restored() and not focused()
    wake()
    close()
    control("status", error="not_running")

    proc = launch("--background")
    time.sleep(1)
    assert restored() and not focused(), "background launch took focus"
    if idle:
        log(phase="background_before_first_editor")
        observe_idle(proc.pid, idle, connected=False)
    log(first_wake_ms=round(wake(), 3))
    enter("after-restart")
    complete(2)
    assert pin() == first
    assert control("messages", message_id)["message"] == original
    until(restored, "submission kept focus")
    wake()
    if isinstance(desk, Xvfb):
        # Measure the real CLI, input guards and X server replies together.
        # Each edit changes the row count in this fixed local catalog. Do
        # not use an elapsed sleep as evidence that a query was handled.
        editor = desk.foreground()

        # /n now fills the viewport with /rename and /unsent present,
        # so a geometry-only probe would time an unchanged window. In
        # this catalog /p, /pi and /pin have six, two and one match.
        def filter_cycle():
            changed, edits = 0, []
            for token, height in [("/", 432), ("p", 262), ("i", 126), ("n", 92),
                                  ("backspace", 126), ("n", 92)]:
                start = time.perf_counter_ns()
                gesture("press", token)
                hwnd = until(lambda: desk.commands(proc.pid, height),
                             f"missing picker after {token} at {height} DIPs", interval=.0004)
                ms = (time.perf_counter_ns() - start) / 1e6
                if token == "/":
                    original_picker = hwnd
                    open_ms = ms
                else:
                    changed += hwnd != original_picker
                    edits.append(ms)
                assert desk.foreground() == editor
                time.sleep(.06)
            gesture("press", "esc")
            until(lambda: not desk.commands(proc.pid, 92), "Esc left /pin visible")
            if expect_reuse:
                assert not changed, "filtering recreated the picker"
            return open_ms, edits, changed

        # Keep the first draw and the first five edits out of both
        # repeated-call distributions and their CPU interval. A driver
        # can compile another shader variant on first use in this process.
        first_slash, first_edits, _ = filter_cycle()
        opened, filtered, changed = [], [], 0
        before = resources(proc.pid)
        for _ in range(samples):
            ms, edits, changes = filter_cycle()
            opened.append(ms)
            filtered.extend(edits)
            changed += changes
        assert pin() == first and focused()
        log(command_edits=len(filtered), changed_window=changed,
            first_slash_ms=round(first_slash, 3),
            first_five_filter_ms=[round(t, 3) for t in first_edits],
            open_p50_ms=round(statistics.median(opened), 3),
            open_p95_ms=round(sorted(opened)[math.ceil(.95 * len(opened)) - 1], 3),
            open_max_ms=round(max(opened), 3),
            filter_p50_ms=round(statistics.median(filtered), 3),
            filter_p95_ms=round(sorted(filtered)[math.ceil(.95 * len(filtered)) - 1], 3),
            filter_max_ms=round(max(filtered), 3),
            start=before, end=resources(proc.pid))
        if navigation:
            gesture("press", "/")
            current = until(lambda: desk.commands(proc.pid, 432), "missing navigation picker")

            def selection():
                return desk.command_pixels(send, current, 44, 68)

            time.sleep(.1)
            first_row = selection()
            gesture("press", "down")
            until(lambda: selection() != first_row, "selection never moved")
            gesture("press", "up")
            until(lambda: selection() == first_row, "selection left stale pixels")
            command_navigation(proc.pid, navigation, lambda key: gesture("press", key))
            until(lambda: selection() == first_row, "selection drifted during repeats")
            assert current == desk.commands(proc.pid, 432) and desk.foreground() == editor
            gesture("press", "esc")
            until(lambda: not desk.commands(proc.pid, 432), "navigation picker stayed open")

            # A resize can reach the X server before the new glyphs.
            # Compare the bottom row at the same desktop point across
            # /ne and /new. Require a settled reference for each, then
            # count the cost of input, polling, capture and JPEG encoding.
            # Keep this separate from the lighter geometry measurements.
            def bottom_row(height):
                hwnd = desk.commands(proc.pid, height)
                if hwnd:
                    return desk.command_pixels(send, hwnd, height - 48, 34)

            reference = {}
            for text, height in [("/ne", 228), ("w", 92)]:
                gesture("text", text)
                until(lambda: desk.commands(proc.pid, height), "missing reference menu")
                time.sleep(.1)
                reference[height] = bottom_row(height)
            assert all(reference.values()) and reference[228] != reference[92]
            times = []
            for _ in range(samples):
                for key, height in [("backspace", 228), ("w", 92)]:
                    start = time.perf_counter_ns()
                    gesture("press", key)
                    until(lambda: bottom_row(height) == reference[height],
                          f"stale command pixels after {key}", interval=.0004)
                    times.append((time.perf_counter_ns() - start) / 1e6)
            log(verified_rows=len(times), pixel_p50_ms=round(statistics.median(times), 3),
                pixel_p95_ms=round(sorted(times)[math.ceil(.95 * len(times)) - 1], 3),
                pixel_max_ms=round(max(times), 3))
            assert pin() == first and focused()
            # A case change keeps the same candidates. An exact /new
            # followed by a folded /NEW may share pixels but must lose
            # the right to run. Enter completes it. A subsequent edit
            # must still operate on the input, not on a pin notice.
            gesture("press", "ctrl+a")
            gesture("text", "/NEW")
            time.sleep(.06)
            assert bottom_row(92) == reference[92]
            gesture("press", "enter")
            gesture("press", "backspace")
            until(lambda: bottom_row(228) == reference[228], "stale action after case edit")
            assert pin() == first and focused()
            gesture("press", "esc")
            until(lambda: not desk.commands(proc.pid, 228), "pixel test picker stayed open")

            # Both models have the local/ prefix. Filtering from "l" to
            # "lo" must reset a selected second row. Further edits need
            # only the editor paint while the menu looks the same.
            gesture("text", "/model l")
            models = until(lambda: desk.commands(proc.pid, 126), "missing model choices")

            def model_rows():
                hwnd = desk.commands(proc.pid, 126)
                if hwnd:
                    if expect_reuse:
                        assert hwnd == models
                    return desk.command_pixels(send, hwnd, 44, 68)

            time.sleep(.1)
            choices = model_rows()
            assert choices
            gesture("press", "down")
            until(lambda: (rows := model_rows()) and rows != choices, "second model never highlighted")
            gesture("press", "o")
            until(lambda: model_rows() == choices, "model highlight survived filtering")
            gesture("press", "backspace")
            time.sleep(.06)
            assert model_rows() == choices
            command_navigation(proc.pid, navigation, lambda key: gesture("press", key),
                               same_choices=True)
            until(lambda: model_rows() == choices, "model rows drifted during repeated edits")
            assert focused()
            gesture("text", "ocal/other")
            until(lambda: desk.commands(proc.pid, 92), "missing exact model after repeated edits")
            gesture("press", "esc")
            until(lambda: not desk.commands(proc.pid, 92), "model picker stayed open")
    second = switch("/new")
    assert second != first, "no fresh pinned session"
    if isinstance(desk, Xvfb):
        if navigation:
            # Send a complete edit and Enter through the real keyboard
            # path without waiting for any intermediate menu geometry.
            # Check the committed pin, even if a fast sequence coalesced
            # into a single paint. Each command needs its own consent.
            seen = {first, second}
            times = []
            for _ in range(samples):
                start = time.perf_counter_ns()
                second = switch("/new")
                times.append((time.perf_counter_ns() - start) / 1e6)
                assert second not in seen and focused()
                seen.add(second)
            log(rapid_confirmations=len(times), confirm_p50_ms=round(statistics.median(times), 3),
                confirm_p95_ms=round(sorted(times)[math.ceil(.95 * len(times)) - 1], 3),
                confirm_max_ms=round(max(times), 3))
        # At the fixed facing edge, the last row of /ne and the single
        # row of /new occupy the same desktop point. Resize under the
        # stationary pointer and click once. The new label must own the
        # click even when no MotionNotify follows the resize.
        gesture("text", "/ne")
        until(lambda: desk.commands(proc.pid, 228), "expected five /ne choices")
        left, top, width, scale = desk.editor()
        point = str(left + width // 2), str(top - round(4 * scale))
        assert send("--no-cursor", "move", *point)["status"] == "ok"
        gesture("press", "w")
        until(lambda: desk.commands(proc.pid, 92), "expected just /new")
        # The geometry checkpoint precedes the software frame submission.
        # Do not depend on an early, deliberately ignored pointer event.
        time.sleep(.06)
        assert send("--no-cursor", "click", *point)["status"] == "ok"
        until(lambda: pin() != second, "click after filtering missed /new")
        assert focused() and pin() != first
        log(command_click="stationary pointer after filtering")
    for command, sid in [("/resume", first), ("/pin", second)]:
        assert switch(f"{command} {sid}") == sid, f"{command} selected the wrong session"
    close()
    assert server.requests == ["read", "show", "show", "handoff", "handoff"]
    log(recall="ok", questions="ok", resume="ok", pin="ok")

    if isinstance(desk, Xvfb):
        # The private desktop is the only place this test issues a click
        # or exercises focus loss during an outstanding inference.
        server.pending = Queue()

        def next_request():
            try:
                request = server.pending.get(timeout=12)
            except Empty as error:
                raise AssertionError(("no model request", control("status"))) from error
            assert not request.payload.get("tools") or "builtin://cyberhand-harness" in request.text
            return request

        def settled(state="idle"):
            def ready():
                info = control("status")
                return info["task"] == state and not info["active"] and not info["preparing"]
            until(ready, "worker did not settle: " + state)

        (root / "config.json").write_text('{"agent":{"model":"local/test"}}')
        catalog = json.loads((root / "models.json").read_text())
        catalog["providers"]["local"]["models"][0]["cache_ttl_minutes"] = 5
        (root / "models.json").write_text(json.dumps(catalog))
        receiver = desk.receiver(alpha=True)
        proc = launch()
        until(focused, "keyboard test window did not open")
        original = desk.editor()
        enter("/move")
        gesture("press", "up")
        until(lambda: desk.editor()[1] < original[1], "keyboard move did not affect position")
        gesture("press", "esc")
        until(lambda: desk.editor() == original, "cancel did not restore the window")
        desk.check_glass(receiver, send, MARGINS)
        assert control("pin", first)["pinned_session"] == first
        (root / "case sample.txt").write_text("attachment-value-842")
        (root / "case other.txt").write_text("unselected-file-209")
        gesture("press", "up")
        # Loading the journal and enumerating the directory each complete
        # asynchronously. Verify the resulting message at the model edge.
        time.sleep(.25)
        gesture("press", "up")
        gesture("press", "down")
        gesture("text", "-reused @case")
        pair = until(lambda: desk.commands(proc.pid, 126), "missing two file choices")
        gesture("text", " sample")
        single = until(lambda: desk.commands(proc.pid, 92), "missing filtered file choice")
        if expect_reuse:
            assert pair == single, "file filtering recreated the picker"
        gesture("press", "enter")
        # The thumbnail extends below the bar. Clicking its body selects
        # the file, while the space beside it still belongs to the desktop.
        desk.check_glass(receiver, send, [(93, 110, True), (114, 104, False), (143, 104, True)])
        gesture("press", "backspace")
        desk.check_glass(receiver, send, [(114, 104, True)])
        gesture("press", "ctrl+z")
        desk.check_glass(receiver, send, [(114, 104, False)])
        # Releasing a captured press in the margin cancels Send. The
        # controller must still own the unsent draft for the hotkey.
        button_x, button_y = desk.action_center()
        left, _, width, _ = desk.editor()
        assert send("--no-cursor", "drag", button_x, button_y,
                    str(left + width - 4), button_y)["status"] == "ok"
        assert control("status")["task"] == "idle" and focused() and server.pending.empty()
        log(glass_input="shaped and alpha", attachment_input="ok", drag_out="ok")
        gesture("press", "alt+x")
        request = next_request()
        assert "after-restart-reused" in request.text and "attachment-value-842" in request.text
        assert "@case sample" not in request.text and "unselected-file-209" not in request.text
        request.call("shell", command='"$CYBERHAND_HARNESS_EXE" status')
        request = next_request()
        receipt = next(json.loads(m["content"]) for m in reversed(request.payload["messages"])
                       if m["role"] == "tool")
        assert receipt["exit_code"] == 0 and json.loads(receipt["stdout"])["pid"] == proc.pid
        request.call("shell", command="/bin/sleep 25")
        task, = until(lambda: control("tasks")["tasks"], "foreground task missing")
        assert not task["background"] and task["tool"] == "shell"
        control("stop", task["id"])
        request = next_request()
        assert task["id"] in request.text and "cancelled" in request.text
        assert control("tasks")["tasks"] == []
        request.finish("cancel-checked")
        settled()
        log(history="ok", file_picker="ok", self_status="ok", cancel_task="ok")

        # Hold a real request across the entire edit. Enter while the
        # worker owns the journal must neither steer it nor queue a switch.
        # Releasing that worker must replace the explanation with the one
        # actionable row, without requiring another keystroke to refresh.
        busy = control("new")["pinned_session"]
        wake()
        enter("hold-session")
        held = next_request()
        until(restored, "editor stayed open after admission")
        wake()
        editor = desk.foreground()
        enter("/new")
        waiting = until(lambda: desk.commands(proc.pid, 54), "busy /new did not show its explanation")
        if expect_reuse:
            # An unavailable command and a typo have identical geometry.
            # The actual rendered explanations must differ and come back
            # exactly on Backspace without clearing the editor or its pin.
            def heading():
                return desk.command_pixels(send, waiting, 10, 34)

            time.sleep(.08)
            explanation = heading()
            gesture("press", "z")
            until(lambda: heading() != explanation, "busy /new looks like a typo")
            gesture("press", "backspace")
            until(lambda: heading() == explanation, "busy command explanation stayed stale")
            gesture("press", "enter")
        assert control("status")["active"] and pin() == busy and server.pending.empty()
        held.finish("session-released")
        settled()
        until(lambda: desk.commands(proc.pid, 92), "idle /new was not refreshed")
        assert focused() and desk.foreground() == editor and pin() == busy and server.pending.empty()
        gesture("press", "enter")
        until(lambda: control("status")["pinned_session"] != busy, "second Enter did not run /new")
        assert pin() not in (first, busy) and server.pending.empty()
        assert control("pin", first)["pinned_session"] == first
        control("hide-all")
        until(restored, "confirmation retained focus")
        log(busy_command="requires a fresh confirmation")

        wake()
        enter("hold-open")
        pending = next_request()
        until(restored, "editor stayed open after admission")
        gesture("press", "alt+z", None)
        until(focused, "focus shortcut did not recover the input")
        before = desk.foreground()
        control("stop")
        pending.cancel()
        report = next_request()
        assert not report.payload.get("tools")
        until(lambda: control("status")["task"] == "stopped", "stopped button stayed stale")
        assert focused() and desk.foreground() == before
        if expect_reuse:
            # The stop signal releases native input while the private
            # report is still outstanding. The old worker owns the pin.
            stopped_pin = pin()
            enter("/new")
            until(lambda: desk.commands(proc.pid, 54), "closing worker offered a new session")
            assert pin() == stopped_pin and focused() and server.pending.empty()
            gesture("press", "esc")
            until(lambda: not desk.commands(proc.pid, 54), "explanation did not dismiss")
        # Click the button on the same window before the closing model
        # returns. Reopening the editor would mask a stale action or hitbox.
        assert send("--no-cursor", "click", *desk.action_center())["status"] == "ok"
        continued = next_request()
        report.cancel()
        assert "Continue the stopped task" in continued.text
        until(restored, "continue kept focus")
        gesture("press", "ctrl+alt+x", None)
        continued.cancel()
        settled("stopped")
        until(focused, "force stop did not restore the input")
        assert server.pending.empty(), "force stop issued an extra model call"
        # The button is a property of the interrupted conversation even
        # when there is no draft. No previous successful usage may leak in.
        stopped_pin = pin()
        usage = control("usage")
        assert usage["outcome"] == "interrupted" and usage["metrics"]["turns"] == 0, usage
        assert control("new")["task"] == "idle"
        assert control("resume", stopped_pin)["task"] == "stopped"
        enter("/retry")
        retry = next_request()
        assert "Continue the stopped task" in retry.text
        retry.finish("continued-twice")
        settled()
        assert control("context")["metrics"]["context_tokens"] == 18050
        wake()
        close()
        desk.lib.XDestroyWindow(desk.display, receiver)
        log(focus="ok", continue_button="ok", force_stop="ok", retry_command="ok")

        # Age only timestamps in this closed, disposable conversation.
        # Keeping byte offsets unchanged exercises the real timer, file
        # guards and HTTP client without a multi-minute delay in every run.
        journal = root / "agent" / "sessions" / (first + ".jsonl")
        raw = journal.read_bytes()
        aged = re.sub(rb'("timestamp_ms":)(\d+)',
                      lambda m: m[1] + str(int(m[2]) - 210_000).encode(), raw)
        assert len(aged) == len(raw) and aged != raw
        journal.write_bytes(aged)
        saved = json.loads(settings.read_text().replace("// keep this comment", ""))
        policy = saved["idle_compact"] = {"before_minutes": 2}
        settings.write_text(json.dumps(saved))
        proc = launch("--background")
        until(lambda: control("status", starting=True), "background launch unavailable")
        assert not control("context")["idle_compact"]["allow_cache_ttl_under_10_minutes"]
        policy.update(allow_cache_ttl_under_10_minutes=True, before_minutes=5)
        settings.write_text(json.dumps(saved))
        control("reload", error="invalid_config")
        policy.update(before_minutes=2, min_tokens=18051)
        settings.write_text(json.dumps(saved))
        assert control("reload")["cache_ttl_minutes"] == 5
        assert control("context")["metrics"]["context_tokens"] == 18050
        assert server.pending.empty() and journal.read_bytes() == aged
        policy.update(min_tokens=18050)
        settings.write_text(json.dumps(saved))
        # Even if an edit has not been reloaded, a changed destination
        # invalidates the result of an unattended, paid summary request.
        control("reload")
        stale = next_request()
        settings.write_text(json.dumps(dict(saved, model="local/other")))
        stale.summarize("stale-checkpoint")
        until(lambda: not control("status")["compacting"], "stale summary stalled")
        assert control("status")["compaction_state"] == "failed"
        assert journal.read_bytes() == aged and restored()
        settings.write_text(json.dumps(saved))
        control("reload")
        checkpoint = next_request()
        assert "hold-open" in checkpoint.text and control("status")["compacting"]
        assert control("status")["compaction_state"] == "running"
        checkpoint.summarize("idle-checkpoint")
        until(lambda: not control("status")["compacting"], "idle summary did not finish")
        assert control("status")["compaction_state"] == "completed"
        rows = journal.read_bytes()
        assert rows.startswith(aged)
        assert json.loads(rows.splitlines()[-1])["details"]["reason"] == "idle"
        assert control("context")["compacted"] and restored()
        control("reload")
        control("compact", "keep-ids")
        checkpoint = next_request()
        assert "idle-checkpoint" in checkpoint.text and "keep-ids" in checkpoint.text
        control("stop")
        checkpoint.cancel()
        until(lambda: not control("status")["compacting"], "summary cancellation stalled")
        assert control("status")["compaction_state"] == "cancelled"
        assert journal.read_bytes() == rows
        wake()
        # Standalone compaction never puts the editor into the agent's
        # running state. The slash command must still cancel its worker.
        enter("/compact cancel-from-editor")
        manual = next_request()
        assert "cancel-from-editor" in manual.text and control("status")["task"] == "idle"
        enter("/stop")
        until(lambda: control("status")["compaction_state"] == "cancelled",
              "editor did not stop standalone compaction")
        manual.cancel()
        assert journal.read_bytes() == rows and focused()
        enter("/compact preserve-ids")
        manual = next_request()
        assert "preserve-ids" in manual.text
        manual.summarize("manual-checkpoint")
        until(lambda: not control("status")["compacting"], "manual summary did not finish")
        assert json.loads(journal.read_bytes().splitlines()[-1])["text"] == "manual-checkpoint"
        assert server.pending.empty()
        # A remote summary queued while the final inference is in flight
        # must outlive a clean handoff without opening or focusing the editor.
        enter("finish-while-queued")
        final = next_request()
        until(restored, "editor stayed visible during final inference")
        waiting = control("compact", "preserve-final")
        assert waiting["compacting"] and waiting["compaction_state"] == "queued"
        control("compact", "duplicate", error="busy")
        # A newer selection is for future inferences. If handoff wins,
        # the queued summary must still use the old request's model and
        # effort. The peer checks both fields before exposing a request.
        assert control("model", "local/other", "--temporary")["profile_pending"]
        final.finish("completed-before-summary")
        checkpoint = next_request()
        assert "preserve-final" in checkpoint.text and "completed-before-summary" in checkpoint.text
        assert control("status")["compaction_state"] == "running" and restored()
        checkpoint.summarize("after-handoff")
        until(lambda: not control("status")["compacting"], "queued summary did not finish")
        receipt = control("context")
        assert receipt["compaction_state"] == "completed" and receipt["compacted"]
        assert not receipt["visible"] and restored()
        assert json.loads(journal.read_bytes().splitlines()[-1])["text"] == "after-handoff"
        assert server.pending.empty()
        assert control("status")["model"] == "local/other"
        assert control("model", "local/test", "--temporary")["effort"] == "high"
        # Submitting a command from a separate process neither consumes a
        # human draft nor treats slash-prefixed text as editor commands.
        control("question", error="no_question")
        control("send", "--draft", error="draft_unavailable")
        control("send", "late", "--steer", "old", error="stale_request")
        invalid = root / "unsupported.bin"
        invalid.write_bytes(b"\x00\xff")
        control("send", "do-not-submit", "--attach", str(invalid), error="input_rejected")
        assert not control("status")["visible"] and server.pending.empty()
        draft = root / "private draft.txt"
        draft.write_text("local-only-1732")
        assert not control("attach", str(draft))["visible"]
        control("quit", error="draft_pending")
        # An IPC session switch must not retarget an unsent file. Closing
        # an empty editor in another session still protects the old draft.
        initial = control("status")["pinned_session"]
        switched = control("new")
        assert switched["attachments"] == 0 and switched["parked_drafts"] == 1
        assert initial in control("sessions")["draft_sessions"]
        control("send", "--draft", error="draft_unavailable")
        control("quit", error="draft_pending")
        assert control("resume", initial)["attachments"] == 1
        receipt = control("send", "/quit", "--attach", str(root / "case sample.txt"))
        turn = next_request()
        pending = control("result", receipt["request_id"])
        assert pending["active"] and pending["result"] is None
        control("result", "old", error="stale_request")
        control("quit", error="busy")
        assert not receipt["visible"] and "local-only-1732" not in turn.text
        assert "/quit" in turn.text and "attachment-value-842" in turn.text
        control("send", "duplicate", error="busy")
        control("send", "late", "--steer", "old", error="stale_request")
        updates = ["correction-592", "add-labels-593", "keep-original-594"]
        for index, text in enumerate(updates, 1):
            # An earlier attachment must not appear after the last
            # correction, even though it expires after one inference.
            files = ["--attach", str(draft)] if index == 2 else []
            reply = control("send", text, *files, "--steer", receipt["request_id"])
            assert reply["queued_messages"] == index and not reply["preparing"]
        control("send", "invalid", "--attach", str(invalid),
                "--steer", receipt["request_id"], error="input_rejected")
        # A current inference owns its original profile. Only the last
        # choice on each axis should reach the next request alongside
        # queued corrections, without rewriting the saved preference.
        saved_settings = settings.read_bytes()
        assert control("model", "local/other", "--temporary")["profile_pending"]
        control("effort", "low", "--temporary")
        assert control("speed")["speeds"] == ["standard", "fast", "ultrafast"]
        # From a parked draft, S in the speed picker must update only
        # the queued profile. A later IPC choice may supersede it.
        control("focus")
        until(focused, "could not focus the editor with queued corrections")
        gesture("press", "ctrl+/")
        enter("speed")
        gesture("press", "down")
        gesture("press", "down")
        gesture("press", "s")
        until(lambda: control("status")["speed"] == "fast", "temporary speed not applied")
        assert control("status")["attachments"] == 1 and settings.read_bytes() == saved_settings
        control("hide")
        until(restored, "speed picker retained focus")
        chosen = control("speed", "ultrafast", "--temporary")
        assert chosen["active_speed"] is None and chosen["speed"] == "ultrafast"
        assert (chosen["active_model"], chosen["active_effort"]) == ("local/test", "high")
        assert chosen["profile_pending"] and chosen["queued_messages"] == len(updates)
        server.expected_profile = ("other", "low")
        turn.call("shell", command="echo ready")
        turn = next_request()
        assert all(turn.text.count(text) == 1 for text in updates)
        positions = [turn.text.index(text) for text in [*updates[:2], "local-only-1732", updates[2]]]
        active = control("status")
        assert positions == sorted(positions) and active["queued_messages"] == 0
        assert (active["active_model"], active["active_effort"]) == ("local/other", "low")
        assert active["active_speed"] == "ultrafast" and turn.payload["service_tier"] == "ultrafast"
        assert not active["profile_pending"] and settings.read_bytes() == saved_settings
        turn.call("show", title="Delivery", text="Pick one", options=["first", "second"],
                  wait_for_reply=True, reported_tier="default")
        until(lambda: control("status")["waiting_for_reply"], "no remote question")
        usage = control("usage")["metrics"]
        assert usage["speed"] == "ultrafast" and usage["reported_tier"] == "default"
        question = control("question")
        assert question["options"] == ["first", "second"] and question["text"] == "Pick one"
        # Editing during a question must keep its reply addressable. The
        # original model should recover its own saved effort automatically.
        restored_profile = control("model", "local/test", "--temporary")
        assert restored_profile["profile_pending"] and restored_profile["effort"] == "high"
        assert restored_profile["waiting_for_reply"] and settings.read_bytes() == saved_settings
        del server.expected_profile
        control("attach", "--focus", "--", str(draft), error="busy")
        assert control("question")["id"] == question["id"]
        assert "Pick one" not in str(control("status"))
        control("answer", question["id"], "--choice", "3", error="invalid_answer")
        control("answer", question["id"], "--choice", "2")
        turn = next_request()
        assert not control("status")["profile_pending"]
        assert "service_tier" not in turn.payload
        answer = next(json.loads(m["content"]) for m in reversed(turn.payload["messages"])
                      if m["role"] == "tool")
        assert answer == {"status": "answered", "choice": 1, "answer": "second"}, answer
        assert "local-only-1732" not in turn.text
        turn.call("show", text="Another?", wait_for_reply=True)
        until(lambda: control("status")["waiting_for_reply"], "second question missing")
        control("answer", question["id"], "late", error="stale_question")
        waiting = control("question")["id"]
        # The editor still holds the original private draft. Only this
        # explicit correction may take it, leaving the question untouched.
        control("send", "--draft", "--steer", "old", error="stale_request")
        queued = control("send", "--draft", "--steer", receipt["request_id"])
        assert queued["queued_messages"] == 1 and not queued["attachments"]
        assert control("question")["id"] == waiting
        control("answer", waiting, "remote-answer-473")
        turn = next_request()
        assert turn.text.count("remote-answer-473") == turn.text.count("local-only-1732") == 1
        assert turn.text.index("local-only-1732") < turn.text.index("remote-answer-473")
        assert control("attach", str(draft))["attachments"] == 1
        turn.call("show", text="Skip this?", options=["one", "two"], wait_for_reply=True)
        until(lambda: focused(card), "skip question missing")
        # Status and control requests synchronize contextual hotkeys.
        # Exercise the first chord before any IPC can repair a late grab.
        gesture("press", "alt+d", card)
        until(lambda: control("status")["confirming_skip"], "question dismissed too soon")
        control("dismiss", error="reply_required")
        gesture("press", "down", card)
        until(lambda: not control("status")["confirming_skip"], "selection did not cancel skip")
        gesture("press", "alt+d", card)
        until(lambda: control("status")["confirming_skip"], "second skip warning missing")
        gesture("press", "alt+d", card)
        turn = next_request()
        answer = next(json.loads(m["content"]) for m in reversed(turn.payload["messages"])
                      if m["role"] == "tool")
        assert answer == {"status": "cancelled"}, answer
        def notice(request, title):
            request.call("show", title=title, text="Details for " + title, wait_for_reply=False)
            return next_request()

        def stack(count, page, hidden=False):
            def matches():
                s = control("status")
                return (s["show_count"], s["show_index"], s["show_hidden"], s["show_visible"]) == (
                    count, page, hidden, bool(count) and not hidden)
            until(matches, f"expected {count} open cards, page {page}, hidden={hidden}")

        # Arrivals stay passive until the user starts reading. A new
        # result must not move a reader off the middle of the stack.
        for caption in ("First notice", "Second notice", "Third notice"):
            turn = notice(turn, caption)
        stack(3, 3)
        control("shows", "0", error="show_unavailable")
        control("shows", "4", error="show_unavailable")
        control("shows")
        until(lambda: focused(card), "notice did not take focus")
        gesture("press", "left", card)
        stack(3, 2)
        original_window = desk.foreground()
        turn = notice(turn, "Fourth notice")
        stack(4, 2)
        assert desk.foreground() == original_window
        click_card(228 - 33, 15)
        stack(4, 1)
        gesture("press", "right", card)
        stack(4, 2)
        # A global Alt+D can temporarily send FocusOut on X11. An
        # actively read stack must keep the keyboard after remounting.
        for index in range(3):
            if index:
                turn = notice(turn, f"Follow-up {index}")
                stack(4, 2)
            gesture("press", "alt+d", card)
            stack(3, 2)
            until(lambda: focused(card), "closing a notice lost keyboard focus", 2)
        click_card(378, 30 + 38)
        stack(3, 2, hidden=True)
        turn = notice(turn, "While hidden")
        stack(4, 2, hidden=True)
        assert send("--no-cursor", "press", "alt+z")["status"] == "ok"
        until(focused, "Alt+Z did not restore the draft")
        stack(4, 2, hidden=True)
        gesture("press", "alt+h")
        stack(4, 2)
        until(lambda: focused(card), "hidden stack did not regain focus")
        gesture("press", "alt+z", card)
        until(focused, "Alt+Z did not move focus back to the editor")
        gesture("press", "ctrl+/")
        enter("hide-shows")
        stack(4, 2, hidden=True)
        gesture("press", "ctrl+/")
        enter("shows")
        stack(4, 2)
        until(lambda: focused(card), "live stack command did not restore the selected page")
        gesture("press", "alt+shift+d", card)
        stack(0, None)
        control("shows", error="show_unavailable")
        control("hide")

        # The reply keeps its own caret and channel. Bulk dismissal may
        # acknowledge all notices, but must never answer a question.
        turn = notice(turn, "Reference")
        turn.call("show", title="Pending reply", text="What changed?", wait_for_reply=True)
        until(lambda: focused(card), "question did not appear above the earlier notice")
        stack(2, 2)
        ident = control("question")["id"]
        gesture("text", "ac", card)
        gesture("press", "left", card)
        gesture("text", "b", card)
        stack(2, 2)
        gesture("press", "alt+left", card)
        stack(2, 1)
        assert control("question")["id"] == ident
        gesture("press", "right", card)
        stack(2, 2)
        assert control("hide-shows")["show_hidden"]
        assert control("shows", "1")["show_index"] == 1
        until(lambda: focused(card), "earlier notice did not return")
        # The title is safe to click. Only the separate action beside
        # the markers may dismiss the notices behind the open question.
        click_card(312, 30 + 38)
        stack(2, 1)
        click_card(394, 15)
        stack(1, 1)
        assert control("question")["id"] == ident and server.pending.empty()
        gesture("press", "enter", card)
        turn = next_request()
        answer = next(json.loads(m["content"]) for m in reversed(turn.payload["messages"])
                      if m["role"] == "tool")
        assert answer == {"status": "answered", "answer": "abc"}, answer
        stack(0, None)
        turn = notice(turn, "Last notice")
        assert not control("hide-all")["show_visible"]
        assert control("focus")["show_visible"]
        until(lambda: focused(card), "notice did not return")
        gesture("press", "alt+d", card)
        stack(0, None)
        turn = notice(turn, "Across turns")
        log(show_stack="paging, hide, focus, close current and close all", skip_question="ok")
        turn.finish("answer-581")
        settled()
        final = control("result", receipt["request_id"])
        assert not final["active"] and final["result"]["status"] == "done"
        assert final["result"]["message"] == "answer-581" and "answer-581" not in str(control("status"))
        control("send", "--draft")
        control("result", receipt["request_id"], error="stale_request")
        turn = next_request()
        assert "local-only-1732" in turn.text
        stack(1, 1)
        assert control("dismiss-all")["show_count"] == 0
        previews = [m["preview"] for m in control("messages")["messages"]]
        for caption in ("First notice", "Second notice", "While hidden", "Across turns"):
            assert previews.count(caption) == 1, previews
        turn.finish("ok")
        settled()
        control("send", "--draft", error="draft_unavailable")
        # A file manager can hand off several paths in one native action.
        # Opening the draft must never submit it or turn on a microphone.
        extra = root / "-文件 #5.txt"
        extra.write_text("second-item-941")
        state = control("attach", "--focus", "--", str(extra), str(draft))
        assert state["visible"] and state["recording"] == "off" and server.pending.empty()
        until(focused, "file attachment did not reveal the editor")
        gesture("press", "enter")
        turn = next_request()
        parts = turn.payload["messages"][-2]["content"]
        assert len(parts) == 2 and "second-item-941" in parts[0]["text"]
        assert "local-only-1732" in parts[1]["text"]
        turn.finish("file manager")
        settled()
        log(remote_input="draft, send, attachments, steering, answers and stale IDs")
        exercise_run(control, server.pending)
        settled()
        exercise_pipeline(control, server.pending, proc.pid)
        settled()
        if isinstance(desk, Xvfb) and os.getenv("CH_TEST_BROWSER"):
            exercise_browser(control, desk, server.pending, root, enter, gesture, focused, settled)
            # With no window manager, closing Chromium can leave X11's
            # root focused instead of PointerRoot. Verify no client owns
            # focus before restoring the test server's original mode.
            root_window = desk.lib.XDefaultRootWindow(desk.display)
            until(lambda: restored() or desk.foreground() == root_window,
                  "browser viewer kept focus after shutdown")
            if desk.foreground() == root_window:
                desk.lib.XSetInputFocus(desk.display, desk.baseline, 1, 0)
                assert restored()

        # Nothing edits the line between an attachment arriving while
        # hidden and sampling the card. A placeholder can have the right
        # hit bounds even when its pixels have never reached the atlas.
        from PIL import Image
        photo = root / "parked.png"
        for index, color in enumerate(((11, 247, 25), (235, 23, 30))):
            Image.new("RGB", (4200, 4200), color).save(photo, compress_level=3)
            if index == 0:
                assert not control("attach", str(photo))["visible"]
            before = resources(proc.pid)
            wake()
            left, top, _, scale = desk.editor()
            at = str(left + round(114 * scale) - 6), str(top + round(98 * scale) - 6)
            session = []

            def painted():
                shot = send("--no-cursor", *session, "screenshot", "--region", *at,
                            "12", "12", "--base64")
                assert shot["status"] == "ok", shot.get("error")
                session[:] = ["--session", shot["session"]]
                image = Image.open(io.BytesIO(base64.b64decode(shot["jpeg_base64"])))
                if max(abs(a - b) for a, b in zip(image.convert("RGB").getpixel((6, 6)), color)) < 35:
                    return True
                # Allow another frame to reach the screen between samples.
                time.sleep(.035)
                return False

            until(painted, "parked photo missing or showing stale pixels")
            if index:
                gesture("press", "ctrl+a")
                gesture("press", "backspace")
            hide()
            assert not control("status")["visible"]
            after = resources(proc.pid)
            log(reopened_thumbnail=index, before_mib=before["rss_mib"],
                hidden_mib=after["rss_mib"], peak_mib=after["peak_rss_mib"])
        control("send", "--draft", error="draft_unavailable")
        wake()
        gesture("text", "cut-me")
        gesture("press", "ctrl+a")
        gesture("press", "ctrl+x")
        gesture("text", "pasted-")
        gesture("press", "ctrl+v")
        time.sleep(.25)
        gesture("press", "enter")
        turn = next_request()
        assert "pasted-cut-me" in turn.text
        turn.finish("keyboard-clipboard")
        settled()
        previous_baseline = desk.baseline
        receiver = desk.receiver()
        serve = desk.selection(receiver, "/quit selected 7593")
        wake()
        enter("/quote")
        until(serve, "application did not request PRIMARY")
        until(focused, "editor did not return after quoting")
        assert server.pending.empty()
        gesture("press", "end")
        gesture("text", "-edited")
        gesture("press", "enter")
        turn = next_request()
        assert "/quit selected 7593" in turn.text and "-edited" in turn.text
        turn.finish("selection")
        settled()
        # Two directories can supply the same visible file name. Test
        # encoded punctuation and spaces, a duplicate and an owner that
        # replies to a file request with a text property instead.
        left = root / "one" / "同名 #1.txt"
        right = root / "two" / left.name
        for path, body in [(left, "left-marker-517"), (right, "right-marker-254")]:
            path.parent.mkdir()
            path.write_text(body)
        uris = "# selection\r\n" + "\r\n".join(p.as_uri() for p in (left, right, left))
        serve = desk.selection(receiver, uris, b"text/uri-list", returned_type=b"UTF8_STRING")
        wake()
        enter("/selected")
        until(serve, "no request for PRIMARY files")
        until(focused, "editor did not return after rejecting an invalid selection")
        control("send", "--draft", error="draft_unavailable")
        # The first Esc can dismiss a validation message. Explicit Hide
        # closes both the notice and the editor before the global shortcut.
        control("hide")
        until(restored, "selection source did not regain focus")
        control("shortcut", "attach", "default", "--temporary")
        # An unfocused history window must never override the foreground
        # file selection, even though both use the same global shortcut.
        control("messages", message_id, "--all-sessions", "--open")
        until(lambda: focused(card), "history did not take focus")
        serve = desk.selection(receiver, uris, b"text/uri-list")
        gesture("press", "alt+shift+x", None)
        until(serve, "selection shortcut did not request files")
        until(focused, "editor did not return after attaching files")
        assert control("status")["attachments"] == 2
        control("dismiss")
        cancel_slow_input(right, desk, send, control, gesture, settled)
        # The draft must survive a moved or unreadable attachment. A
        # partial turn would give the model misleading evidence.
        displaced = right.rename(root / "moved.txt")
        control("send", "--draft", error="input_rejected")
        displaced.rename(right)
        right.chmod(0)
        try:
            restricted = not os.access(right, os.R_OK)
            if restricted:
                control("send", "--draft", error="input_rejected")
            else:
                assert os.geteuid() == 0, "test file remains readable"
        finally:
            right.chmod(0o600)
        assert server.pending.empty()
        control("send", "--draft")
        turn = next_request()
        assert turn.text.count("left-marker-517") == turn.text.count("right-marker-254") == 1
        assert turn.text.index("left-marker-517") < turn.text.index("right-marker-254")
        turn.finish("both files received")
        settled()
        # Repeat with a sparse file so the size check runs before the
        # request can allocate the entire attachment in the desktop process.
        large = root / "large.png"
        with large.open("wb") as file:
            file.truncate((32 << 20) + 1)
        control("send", "oversized", "--attach", str(large), error="input_rejected")
        assert server.pending.empty()
        log(selection="quoted text, URI typing, same names, moved, oversized",
            unreadable="rejected" if restricted else "skipped (privileged user)")
        desk.lib.XDestroyWindow(desk.display, receiver)
        desk.lib.XSync(desk.display, False)
        desk.baseline = previous_baseline
        catalog["providers"]["local"]["models"][0]["input"] = ["text", "image"]
        (root / "models.json").write_text(json.dumps(catalog))
        control("reload")
        # The displayed pixels, archived snapshot and later quotation
        # must agree even if the source changes while the app is open.
        control("new")
        control("send", "open a local picture")
        shown = root / "shown.png"
        shown.write_bytes(b"not an image")
        next_request().call("show", image=str(shown))
        retry = next_request()
        assert "Image preview failed" in retry.text and not control("status")["show_count"]
        color = (27, 180, 84)
        Image.new("RGB", (420, 280), color).save(shown)
        retry.call("show", image=str(shown), title="Original", files=[str(left)])
        received = next_request()
        assert "delivered" in received.text
        stack(1, 1)
        received.finish("shown")
        settled()
        control("dismiss")
        Image.new("RGB", (20, 20), (213, 23, 68)).save(shown)
        entry, = control("messages")["messages"]
        snapshot = control("messages", entry["id"])["message"]
        assert snapshot["image"] and snapshot["files"] == 1
        control("messages", entry["id"], "--open")
        until(lambda: focused(card), "archived picture did not open")
        click_card(394, 23)
        until(lambda: control("status")["attachments"] == 1 and focused(), "picture not quoted")
        gesture("press", "enter")
        quote = next_request()
        assert "image_preview_attached" in quote.text
        parts = [part for m in quote.payload["messages"] if isinstance(m.get("content"), list)
                 for part in m["content"] if part["type"] == "image_url"]
        assert len(parts) == 1, len(parts)
        data = base64.b64decode(parts[0]["image_url"]["url"].split(",")[1], validate=True)
        with Image.open(io.BytesIO(data)) as preview:
            assert preview.width <= 352 and preview.height <= 208
            assert preview.convert("RGB").getpixel((10, 10)) == color
        quote.finish("quoted")
        settled()
        log(show_image="invalid file retry, displayed, replaced, reopened and quoted original pixels")
        control("new")
        picker = "CyberHand snip"

        def begin_snip():
            enter("/snip")
            try:
                until(lambda: focused(picker), "screen picker did not focus", timeout=4)
            except TimeoutError:
                log(picker_status=control("status"), foreground=desk.foreground(),
                    editor=focused(), baseline=desk.baseline)
                raise
            assert control("status")["snipping"]
            control("send", "blocked", error="busy")

        def check_snip(size):
            until(focused, "screen picker did not restore editor")
            assert server.pending.empty()
            gesture("press", "enter")
            request = next_request()
            message = next(m for m in reversed(request.payload["messages"])
                           if m["role"] == "user" and isinstance(m["content"], list)
                           and any(p["type"] == "image_url" for p in m["content"]))
            part, = [p for p in message["content"] if p["type"] == "image_url"]
            source = part["image_url"]["url"]
            assert source.startswith("data:image/png;base64,")
            png = base64.b64decode(source.split(",")[1], validate=True)
            assert struct.unpack(">II", png[16:24]) == size, png[:24]
            request.finish("screen")
            settled()
            wake()
        wake()
        begin_snip()
        gesture("press", "esc", picker)
        until(focused, "cancel did not restore the editor")
        control("send", "--draft", error="draft_unavailable")
        begin_snip()
        for key in ("home", "enter", "ctrl+right", "shift+down", "enter"):
            gesture("press", key, picker)
        check_snip((101, 11))
        begin_snip()
        assert send("--no-cursor", "drag", "201", "176", "101", "81")["status"] == "ok"
        check_snip((101, 96))
        log(region="cancel, keyboard and reverse drag")
        close()
        log(short_cache="opt-in only", threshold="inclusive", compaction="ok", cancel_summary="ok",
            queued_handoff="no focus change")

        # Inspect the wire payload, independently of the cached selection
        # in the tray, the shared CLI setting and the task receipt.
        server.responses = Queue()
        # Omit default_effort to exercise the bundled recommendation on
        # a compatible gateway, including a return from a saved override.
        astra_profile = "local/gpt-6.3-astra"
        catalog["providers"]["local"]["models"].append(
            dict(id="gpt-6.3-astra", api="openai-responses", efforts=["low", "medium", "high"]))
        (root / "models.json").write_text(json.dumps(catalog))
        settings.write_text(json.dumps(dict(model=astra_profile, efforts={astra_profile: "high"})))
        proc = launch()
        until(focused, "Responses editor did not open")

        def verify_effort(level):
            assert control("status")["effort"] == level
            enter("check-" + level)
            payload = server.responses.get(timeout=12)
            assert payload["model"] == "gpt-6.3-astra" and "reasoning_effort" not in payload
            assert payload["reasoning"]["effort"] == level
            settled()
            assert control("usage")["metrics"]["effort"] == level
            wake()

        assert control("effort")["default_effort"] == "low"
        verify_effort("high")
        control("effort", "medium", "--temporary")
        verify_effort("medium")
        control("reload")
        verify_effort("high")
        enter("/effort default")
        until(lambda: control("status")["effort"] == "low", "default effort did not apply")
        verify_effort("low")
        assert json.loads(settings.read_text())["efforts"][astra_profile] is None
        assert server.responses.empty()
        close()
        log(responses_effort=["high", "medium", "high", "low"])

        if virtual_mic:
            # The private server has only a sine generator. Select its
            # symbolic name explicitly, never the host default endpoint.
            env["TEST_TRANSCRIPTION"] = "loopback"
            server.transcribed = threading.Event()
            saved = dict(model="local/test", efforts={"local/test": "high"},
                         microphone="cyberhand_test_mic",
                         transcription=dict(url=f"http://127.0.0.1:{server.server_port}/transcribe",
                                            api_key_env="TEST_TRANSCRIPTION"))
            settings.write_text(json.dumps(saved))
            model = catalog["providers"]["local"]["models"][0]
            model["input"] = ["text", "audio"]
            (root / "models.json").write_text(json.dumps(catalog))
            receiver = desk.receiver(alpha=True)
            proc = launch()
            until(focused, "voice test window did not open")

            def mode(surface, recording):
                def ready():
                    status = control("status")
                    return (status["input_mode"], status["recording"]) == (surface, recording)
                try:
                    until(ready, f"expected {surface} with {recording} microphone")
                except TimeoutError:
                    log(audio_status=control("status"))
                    raise

            def check_tone(request):
                with wave.open(io.BytesIO(request.recordings()[-1]), "rb") as wav:
                    assert wav.getparams()[:3] == (1, 2, 16000)
                    frames = wav.readframes(wav.getnframes())
                    # A short first packet is valid. Silence or an empty
                    # WAV cannot pass for the injected sine source.
                    assert len(frames) > 0 and len(set(frames)) > 16

            def wait_audio():
                # Some virtual sources replay two seconds of old packets
                # on open. The device can be listening before the first
                # usable sample is ready. Wait for actual captured input.
                def usable():
                    time.sleep(.1)
                    return control("status")["recording_ready"]
                until(usable, "microphone never delivered a live packet", timeout=6)

            defaults = control("status")
            assert defaults["voice_input"] == "native"
            assert not defaults["keep_open_after_send"] and not defaults["auto_record_next_turn"]
            devices = control("mic")
            assert devices["microphone"] == "cyberhand_test_mic"
            assert [d["id"] for d in devices["microphones"]] == ["cyberhand_test_mic"]
            assert "microphone" not in control("status")
            control("mic", "not-an-endpoint", error="microphone_unavailable")
            assert control("mic", "default", "--temporary")["microphone"] is None
            assert control("mic")["microphone"] is None
            assert "cyberhand_test_mic" == json.loads(settings.read_text())["microphone"]
            control("mic", "cyberhand_test_mic")
            control("voice-wake", "on", error="voice_wake_unconfigured")
            # Saving one switch must not persist any temporary choices.
            assert control("keep-open-after-send", "on", "--temporary")["keep_open_after_send"]
            assert control("auto-record-next-turn", "on")["auto_record_next_turn"]
            prefs = json.loads(settings.read_text())
            assert prefs["auto_record_next_turn"] and "keep_open_after_send" not in prefs
            assert not control("auto-record-next-turn", "off", "--temporary")["auto_record_next_turn"]
            reloaded_prefs = control("reload")
            assert reloaded_prefs["auto_record_next_turn"] and not reloaded_prefs["keep_open_after_send"]
            # One-shot speech must return to the parked text even when
            # normal spoken requests would start another take.
            gesture("text", "parked-draft")
            gesture("press", "alt+v")
            mode("voice", "listening")
            wait_audio()
            assert control("mic", "cyberhand_test_mic", "--temporary")["recording"] == "listening"
            assert control("shortcut", "wake", "alt+x", "--temporary")["recording"] == "listening"
            enter("/pause")
            mode("voice", "paused")
            enter("/resume-recording")
            mode("voice", "listening")
            gesture("press", "alt+space")
            mode("voice", "paused")
            gesture("press", "alt+c")
            mode("voice", "listening")
            gesture("press", "alt+r")
            gesture("text", "@case sample")
            wait_audio()
            gesture("press", "enter")
            gesture("press", "alt+x")
            voice = next_request()
            check_tone(voice)
            assert "attachment-value-842" in voice.text and "parked-draft" not in voice.text
            assert not server.transcribed.is_set()
            voice.call("show", title="Reply", text="Choose a response", wait_for_reply=True)
            until(lambda: focused(card), "voice question did not open")
            gesture("press", "alt+v", card)
            mode("text", "listening")
            wait_audio()
            gesture("press", "alt+x", card)
            answer = next_request()
            assert len(answer.recordings()) == 2
            check_tone(answer)
            answer.finish("voice-received")
            settled()
            assert not control("status")["visible"]
            wake()
            mode("text", "off")
            gesture("press", "alt+x")
            text = next_request()
            assert "parked-draft" in text.text
            text.finish("text-received")
            settled()
            wake()
            left, _, width, _ = desk.editor()
            center = left + width // 2
            gesture("press", "alt+s")
            mode("voice", "listening")
            wait_audio()
            desk.check_glass(receiver, send, [(12, 60, True), (379, 33, True),
                                              (208, 104, True), (208, 60, False)], width=416, center=center)
            mode("voice", "paused")
            gesture("press", "alt+c")
            mode("voice", "listening")
            gesture("press", "alt+s")
            mode("text", "paused")
            desk.check_glass(receiver, send, [(465, 60, False), (602, 60, True)], center=center)
            mode("text", "paused")
            desk.lib.XDestroyWindow(desk.display, receiver)
            log(voice_hit_test="pause and restore editor width")
            assert control("reload")["reload_pending"]
            gesture("press", "alt+s")
            mode("voice", "paused")
            gesture("press", "alt+c")
            mode("voice", "listening")
            assert not control("hide")["visible"]
            until(restored, "hidden voice editor kept focus")
            wake()
            mode("voice", "paused")
            assert control("status")["auto_record_next_turn"]
            gesture("press", "alt+x")
            paused = next_request()
            mode("voice", "off")
            pending = control("status")
            assert not pending["visible"] and pending["next_recording_pending"]
            paused.finish("sent-paused")
            settled()
            until(focused, "automatic follow-up did not reveal the voice editor")
            mode("voice", "listening")
            wait_audio()
            assert control("keep-open-after-send", "on")["keep_open_after_send"]
            assert json.loads(settings.read_text())["keep_open_after_send"]
            editor = desk.foreground()
            gesture("press", "enter")
            spoken = next_request()
            check_tone(spoken)
            mode("voice", "off")
            pending = control("status")
            assert pending["visible"] and pending["next_recording_pending"]
            assert desk.foreground() == editor
            spoken.finish("second-turn")
            settled()
            mode("voice", "listening")
            wait_audio()
            assert desk.foreground() == editor and server.pending.empty()
            gesture("press", "esc")
            mode("voice", "off")
            gesture("press", "alt+x")
            wait_audio()
            gesture("press", "enter")
            spoken = next_request()
            cancelled = control("hide")
            assert not cancelled["visible"] and not cancelled["next_recording_pending"]
            spoken.finish("manually-hidden")
            settled()
            assert not control("status")["visible"]
            mode("voice", "off")
            assert not control("keep-open-after-send", "off")["keep_open_after_send"]
            assert not control("auto-record-next-turn", "off")["auto_record_next_turn"]
            log(continuous_voice="hidden return, retained editor and manual cancellation")
            control("focus")
            until(focused, "could not focus the silent voice editor")
            hide()
            assert control("status")["input_mode"] == "voice"
            control("new")
            model["input"] = ["text"]
            (root / "models.json").write_text(json.dumps(catalog))
            hidden = control("reload")
            assert not hidden["visible"] and hidden["input_mode"] == "text"
            assert hidden["voice_input"] == "dictation"
            wake()
            mode("text", "off")
            gesture("text", "draft-!")
            gesture("press", "left")
            gesture("press", "alt+v")
            mode("dictation", "listening")
            wait_audio()
            gesture("press", "alt+x")
            assert server.transcribed.wait(5)
            mode("text", "off")
            assert server.pending.empty() and focused()
            gesture("press", "enter")
            text = next_request()
            assert "draft-inserted!" in text.text and not text.recordings()
            text.finish("dictated")
            settled()
            wake()
            server.streaming = Queue()
            saved["transcription"]["url"] = f"ws://127.0.0.1:{server.server_port}/stream"
            settings.write_text(json.dumps(saved))
            assert control("reload")["voice_input"] == "dictation"
            gesture("text", "saved-draft!")
            gesture("press", "left")
            gesture("press", "alt+v")
            assert server.streaming.get(timeout=8) == "partial"
            gesture("press", "esc")
            assert server.streaming.get(timeout=5) == "cancelled"
            mode("text", "off")
            for undo in (True, False):
                gesture("press", "alt+v")
                assert server.streaming.get(timeout=8) == "partial"
                gesture("press", "alt+space")
                mode("dictation", "paused")
                gesture("press", "alt+c")
                mode("dictation", "listening")
                gesture("press", "alt+x")
                assert server.streaming.get(timeout=5) == "final"
                mode("text", "off")
                assert server.pending.empty() and focused()
                if undo:
                    gesture("press", "ctrl+z")
            gesture("press", "enter")
            text = next_request()
            assert "saved-draftspoken!" in text.text and "mistake" not in text.text
            assert "corrected" not in text.text and not text.recordings()
            text.call("show", title="Reply", text="Answer using dictation", wait_for_reply=True)
            until(lambda: focused(card), "dictation question did not open")
            gesture("press", "alt+v", card)
            assert server.streaming.get(timeout=8) == "partial"
            gesture("press", "alt+x", card)
            assert server.streaming.get(timeout=5) == "final"
            mode("text", "off")
            assert server.pending.empty()
            gesture("press", "enter", card)
            answer = next_request()
            assert "spoken" in answer.text and not answer.recordings()
            answer.finish("dictation answer")
            settled()
            log(streaming="live, cancel, pause, resume, undo, explicit send and reply")
            # Send a real PCM stream to the private output device, then
            # remove the profile from Harness. Replaying after a restart
            # must work offline without adding audio to the next request.
            server.narrations = []
            server.pcm = struct.pack("<24000h", *(int(7000 * math.sin(math.tau * i / 48))
                                                   for i in range(24000)))
            saved["speech"] = dict(model="local/say", voice="test")
            settings.write_text(json.dumps(saved))
            catalog["providers"]["local"]["models"].append(
                dict(id="say", type="tts", api="openai-tts", input=["text"], output=["audio"]))
            (root / "models.json").write_text(json.dumps(catalog))
            assert control("reload")["speech"]
            # Unlike a spoken question, a notification has no outstanding
            # user answer. Cancelling its tool future must still journal
            # the part that reached the device, and only that part.
            original_pcm = server.pcm
            server.pcm = original_pcm * 4
            interrupted = control("new")["pinned_session"]
            control("send", "interrupt it")
            next_request().call("speak", text="Read the original")
            until(lambda: server.narrations, "narration did not start")
            time.sleep(.5)
            control("force-stop")
            settled("stopped")
            partial, = control("messages")["messages"]
            assert not partial["complete"] and 0 < partial["duration_ms"] < 4000
            assert control("messages", partial["id"])["message"]["text"] == "Read the original"
            interrupted_log = root / "agent" / "sessions" / (interrupted + ".jsonl")
            entry, = (e for e in map(json.loads, interrupted_log.read_bytes().splitlines())
                      if e.get("role") == "presentation")
            played = base64.b64decode(entry["base64"], validate=True)
            assert server.pcm.startswith(played) and len(played) // 48 == partial["duration_ms"]
            server.pcm = original_pcm
            sid = control("new")["pinned_session"]
            control("send", "read it")
            next_request().call("speak", text="Read the original")
            narrated = next_request()
            assert "delivered" in narrated.text and not narrated.recordings()
            narrated.finish("done")
            settled()
            saved.pop("speech")
            saved["pinned_session"] = sid
            settings.write_text(json.dumps(saved))
            assert control("quit")["quitting"]
            assert proc.wait(timeout=10) == 0
            proc = launch("--background")
            until(lambda: control("status", starting=True), "history instance did not start")
            assert not control("status")["speech"]
            speech, = control("messages")["messages"]
            assert speech["kind"] == "speak" and speech["complete"] and speech["duration_ms"] == 1000
            assert control("messages", speech["id"])["message"]["text"] == "Read the original"
            journal = root / "agent" / "sessions" / (sid + ".jsonl")
            original_log = journal.read_bytes()
            record = next(e for e in map(json.loads, original_log.splitlines())
                          if e.get("role") == "presentation")
            assert base64.b64decode(record["base64"], validate=True) == server.pcm
            assert control("messages", speech["id"], "--play")["replaying"]
            until(lambda: focused(card), "replay card did not open")
            until(lambda: not control("status")["replaying"], "replay did not finish")
            click_card(306, 23)
            until(lambda: control("status")["replaying"], "floating play button missed")
            click_card(306, 23)
            until(lambda: not control("status")["replaying"], "floating stop button missed")
            gesture("press", "space", card)
            until(lambda: control("status")["replaying"], "space did not replay")
            gesture("press", "alt+h", card)
            until(lambda: not control("status")["visible"], "history editor did not hide")
            assert not control("status")["replaying"] and not control("status")["show_visible"]
            assert control("focus")["viewing_message"]
            assert not control("dismiss")["viewing_message"]
            assert server.narrations == ["Read the original"] * 2 and server.pending.empty()
            assert journal.read_bytes() == original_log
            log(messages="interrupted speech, offline replay, original text, exact PCM and hide")
            # Explicit quotation carries the script alone into the new
            # request. Neither an old turn nor the playback samples follow.
            new_pin = control("new")["pinned_session"]
            assert control("messages", speech["id"], "--all-sessions", "--attach")["attachments"] == 1
            until(focused, "quotation did not reveal the draft")
            assert server.pending.empty() and not control("status")["active"]
            control("send", "--draft")
            quotation = next_request()
            assert "Read the original" in quotation.text and not quotation.recordings()
            assert sid not in quotation.text and control("status")["pinned_session"] == new_pin
            quotation.finish("quoted")
            settled()
            assert journal.read_bytes() == original_log
            log(attachments="history focus, shared shortcut, undo, cross-session speech transcript")
            control("focus")
            until(focused, "editor did not return after replay")
            close()
            log(voice="direct and dictated", paused="retained", voice_commands="ok", voice_reply="ok")

    assert not server.wake_attempts, "configured detector contacted without opt-in"
    detector["enabled"] = True
    settings.write_text(json.dumps(profile))
    proc = launch()
    until(lambda: server.wake_attempts, "background detector did not connect")
    assert restored() and not focused(), "standby opened an editor"
    wake()
    hide()
    previous = len(server.wake_attempts)
    until(lambda: len(server.wake_attempts) > previous, "no retry while hidden")
    assert restored() and not focused(), "retry interrupted the desktop"
    until(lambda: control("status")["wake_state"] == "retrying", "retry not visible to CLI")
    assert control("force-stop")["wake_state"] == "off"
    assert json.loads(settings.read_text())["voice_wake"]["enabled"]
    assert control("voice-wake", "on", "--temporary")["voice_wake"]
    assert not control("voice-wake", "off")["voice_wake"]
    assert not json.loads(settings.read_text())["voice_wake"]["enabled"]
    assert control("quit")["quitting"]
    assert proc.wait(timeout=10) == 0
    control("status", error="not_running")
    log(voice_wake="opt-in and retry while hidden")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("app", type=Path)
    parser.add_argument("--samples", type=int, default=12)
    parser.add_argument("--idle", type=float, default=5)
    parser.add_argument("--expect-reuse", action="store_true",
                        help="verify retained picker IDs and busy-command feedback on Xvfb")
    parser.add_argument("--cold-commands", action="store_true",
                        help="only measure fresh Xvfb launches and the first slash in each")
    parser.add_argument("--navigation", type=int, default=0,
                        help="seconds per command navigation rate on Xvfb")
    parser.add_argument("--virtual-mic", action="store_true",
                        help="exercise a private PulseAudio source named cyberhand_test_mic on Xvfb")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--xvfb", action="store_true")
    mode.add_argument("--interactive", action="store_true")
    args = parser.parse_args()
    if args.expect_reuse and not args.xvfb:
        parser.error("--expect-reuse requires --xvfb")
    if args.navigation < 0 or (args.navigation and (not args.xvfb or args.cold_commands)):
        parser.error("--navigation requires non-negative seconds and a regular --xvfb run")
    if args.cold_commands and (not args.xvfb or args.expect_reuse or args.virtual_mic):
        parser.error("--cold-commands requires --xvfb without --expect-reuse or --virtual-mic")
    if not __debug__ or args.samples < 1 or not math.isfinite(args.idle) or args.idle < 0:
        parser.error("enable assertions, use positive samples and a non-negative idle interval")
    if args.virtual_mic and (not args.xvfb or os.getenv("PULSE_SOURCE") != "cyberhand_test_mic"
                             or not os.getenv("PULSE_SERVER", "").startswith("unix:/")):
        parser.error("virtual microphone test requires Xvfb and a private local test source")
    if args.xvfb and sys.platform == "linux":
        desk = Xvfb()
    elif args.interactive and sys.platform == "win32":
        desk = Windows()
    else:
        parser.error("use --xvfb on a private X server or --interactive on idle Windows")
    with tempfile.TemporaryDirectory(prefix="cyberhand-harness-") as home, \
            ThreadingHTTPServer(("127.0.0.1", 0), Question) as server:
        server.requests = []
        server.wake_attempts = []
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        if os.name == "nt":
            # The native cache directory must already exist in a fresh
            # Windows profile for the desktop input lock to resolve.
            (Path(home) / "AppData" / "Local").mkdir(parents=True)
        env = dict(environment(home), HOME=home, USERPROFILE=home,
                   NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
        cli = args.cli.resolve(strict=True)
        try:
            # Keep the driver on the real desktop lock even though its
            # task journals and the model's profile are disposable.
            driver = environment(home)
            with service(cli, driver), connection(cli, driver) as send, ExitStack() as cleanup:
                exercise(args.app.resolve(strict=True), env, server, desk, send,
                         args.samples, args.idle, cleanup, args.virtual_mic, args.expect_reuse,
                         args.cold_commands, args.navigation)
                if args.expect_reuse:
                    exercise_provider_tiers(args.app.resolve(strict=True), desk, send)
        finally:
            server.shutdown()
            worker.join()
            if isinstance(desk, Xvfb):
                desk.lib.XCloseDisplay(desk.display)


if __name__ == "__main__":
    main()
