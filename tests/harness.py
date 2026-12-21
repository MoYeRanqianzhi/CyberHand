"""Exercise the floating editor, replies, pinned sessions and background wake.

The CLI sends every gesture. The observer never sets focus.
Use a private Xvfb or an idle Windows desktop with no other
Harness instance. All requests go to a disposable loopback service.
"""
import argparse
from contextlib import ExitStack
import ctypes as c
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import uuid

from benchmark import log, observe_idle, resources
from resident import connection, environment, flags, service


def until(predicate, message, timeout=12):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if result := predicate():
            return result
        time.sleep(.002)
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

    def focused(self, pid, title):
        hwnd = self.foreground()
        if hwnd <= 1 or hwnd == self.baseline:
            return False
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


class Question(BaseHTTPRequestHandler):
    """Two consecutive questions and a follow-up requiring the same journal."""

    def log_message(self, *args):
        pass

    def do_GET(self):
        # Reject every upgrade before the microphone can open. The next
        # handshake proves the resident listener survived a closed editor.
        assert self.path == "/v1/wake" and self.headers["Upgrade"].lower() == "websocket"
        self.server.wake_attempts.append(time.monotonic())
        self.send_response(503)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_POST(self):
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert self.path == "/v1/chat/completions" and payload["model"] == "test"
        assert payload.get("reasoning_effort") == "high"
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
        result = json.dumps({"choices": [{"finish_reason": "tool_calls",
                                         "message": {"tool_calls": [call]}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(result)))
        self.end_headers()
        self.wfile.write(result)


def exercise(app, env, server, desk, send, samples, idle, cleanup):
    root = Path(env["CYBERHAND_HOME"])
    settings = root / "app.jsonc"
    # No enabled flag means no connections, even across a restart.
    detector = dict(url=f"ws://127.0.0.1:{server.server_port}/v1/wake", keywords=["Example"])
    profile = dict(attach=None, microphone=f"missing-{uuid.uuid4()}", voice_wake=detector)
    settings.write_text("// keep this comment\n" + json.dumps(profile, indent=2))
    (root / "models.json").write_text(json.dumps({"providers": {"local": {
        "base_url": f"http://127.0.0.1:{server.server_port}/v1",
        "models": [{"id": "test", "efforts": ["low", "high"]}, {"id": "other"}]}}}))
    (root / "config.json").write_text('{"agent":{"model":"local/test","shell":false}}')
    title, card = "CyberHand Harness", "CyberHand show"

    def control(*args, error=None):
        result = subprocess.run([app, *args], env=env, capture_output=True,
                                creationflags=flags, timeout=15)
        reply = json.loads(result.stdout)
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
        if hold and receipt.get("error") == "keyboard focus or layout changed during hold":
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
    gesture("text", "first-draft")
    hide(hold=True)
    # All of these calls address the same resident process. A failed
    # reload must leave the draft and focus intact and be recoverable.
    status = control("status")
    assert status["pid"] == proc.pid and not status["visible"] and status["task"] == "idle"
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
    assert not control("hide")["visible"]
    until(restored, "remote hide did not return focus")
    times = []
    for _ in range(samples):
        times.append(wake())
        hide()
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
    assert launch().wait(timeout=10) == 0
    until(focused, "second launch lost the editor")
    gesture("press", "enter")
    until(lambda: focused(card), "question did not obtain focus")
    assert control("status")["waiting_for_reply"]
    control("reload", error="busy")
    control("new", error="busy")
    assert focused(card)
    gesture("press", "down", card)
    previous = desk.foreground()
    gesture("press", "enter", card, dismiss=True)
    until(lambda: desk.foreground() != previous and focused(card), "second question did not open")
    # The last row accepts free text. A slash command here must reach
    # the asking model verbatim without changing the editor's session.
    gesture("press", "up", card)
    gesture("text", "/new", card)
    gesture("press", "enter", card)
    complete(1)
    first = pin()
    until(restored, "question kept focus")
    until(lambda: not control("status")["active"], "worker did not release the session")
    assert control("usage")["metrics"]["effort"] == "high"
    assert first in control("sessions")["sessions"]
    fresh = control("new")["pinned_session"]
    assert first != fresh == pin()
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
    until(restored, "submission kept focus")
    wake()
    second = switch("/new")
    assert second != first, "no fresh pinned session"
    for command, sid in [("/resume", first), ("/pin", second)]:
        assert switch(f"{command} {sid}") == sid, f"{command} selected the wrong session"
    close()
    assert server.requests == ["read", "show", "show", "handoff", "handoff"]
    log(recall="ok", questions="ok", resume="ok", pin="ok")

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
    wake()
    close()
    log(voice_wake="opt-in and retry while hidden")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("app", type=Path)
    parser.add_argument("--samples", type=int, default=12)
    parser.add_argument("--idle", type=float, default=5)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--xvfb", action="store_true")
    mode.add_argument("--interactive", action="store_true")
    args = parser.parse_args()
    if not __debug__ or args.samples < 1 or not math.isfinite(args.idle) or args.idle < 0:
        parser.error("enable assertions, use positive samples and a non-negative idle interval")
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
                         args.samples, args.idle, cleanup)
        finally:
            server.shutdown()
            worker.join()
            if isinstance(desk, Xvfb):
                desk.lib.XCloseDisplay(desk.display)


if __name__ == "__main__":
    main()
