"""Exercise both local delivery modes on an interactive desktop without clicks.

The service is always scoped to a disposable home. Paths, session identity and
the temporary directory must follow the client even if the service started in
a different directory. No desktop images are printed.
"""
import base64
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)


def invoke(binary, env, *args, cwd=None, fail=False):
    p = subprocess.run([binary, "use", *args], capture_output=True, cwd=cwd,
                       env=env, timeout=25, creationflags=flags)
    result = json.loads(p.stdout)
    assert (p.returncode != 0) == fail, (args, result.get("error"), p.stderr)
    assert (result["status"] == "error") == fail
    return result


@contextmanager
def service(binary, env):
    def manage(verb):
        return invoke(binary, env, "daemon", verb)

    assert not manage("status")["running"]
    try:
        start = manage("start")
        assert start["running"] and start["pid"] > 0
        assert manage("status") == start == manage("start")
        yield start["pid"]
    finally:
        assert not manage("stop")["running"]
        assert not manage("status")["running"]


@contextmanager
def connection(binary, env, cwd=None):
    with subprocess.Popen([binary, "use", "connect"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, env=env, cwd=cwd, creationflags=flags) as p:
        def request(*args):
            p.stdin.write(json.dumps(args).encode() + b"\n")
            p.stdin.flush()
            line = p.stdout.readline()
            assert line, ("bridge closed", p.poll())
            return json.loads(line)

        try:
            yield request
        finally:
            p.stdin.close()
            assert p.wait(timeout=10) == 0
            assert not p.stdout.read(), "extra JSON result at EOF"


def environment(root):
    env = dict(os.environ, CYBERHAND_HOME=str(root), TMP=str(root), PATH="",
               TEMP=str(root), TMPDIR=str(root))
    for name in ["CYBERHAND_SESSION", "CODEX_THREAD_ID", "CODEX_SESSION_ID", "PI_SESSION_ID",
                 "OPENCODE_SESSION_ID", "CLAUDE_CODE_SESSION_ID", "GEMINI_SESSION_ID", "DSH_SESSION_ID"]:
        env.pop(name, None)
    return env


def cursor_presented(hwnd):
    """Check the actual compositor state, including a still-mapped HWND."""
    import ctypes as c
    handle = c.c_void_p(hwnd)
    user = c.windll.user32
    if not user.IsWindowVisible(handle):
        return False
    mask = c.c_uint32()
    # DWMWA_CLOAKED distinguishes an application hiding its own surface
    # from a shell hiding windows on another desktop. Never treat a failed
    # query or a shell-only cloak as proof of a successful park.
    result = c.windll.dwmapi.DwmGetWindowAttribute(handle, 14, c.byref(mask), c.sizeof(mask))
    if result < 0 and not user.IsWindow(handle):
        return False  # The idle timeout destroyed the HWND during the query.
    assert result >= 0, ("cannot query agent cursor", result)
    assert mask.value == 0 or mask.value & 1, ("unexpected system cloak", mask.value)
    return mask.value == 0


def check_idle_cursor(binary, env):
    if os.name != "nt":
        return
    import ctypes as c
    user = c.windll.user32
    user.FindWindowW.restype = c.c_void_p
    user.FindWindowW.argtypes = [c.c_wchar_p, c.c_wchar_p]
    # A parked surface must not appear as an actionable window through
    # accessibility. Neither the title nor the HWND alone proves visibility.
    windows = invoke(binary, env, "--input", "accessibility", "--no-cursor", "list-windows")
    assert not any(w["title"] == "CyberHand cursor" for w in windows["data"]["windows"])
    # A completed request must not leave an overlay on the screen. Keep
    # checking during the warm interval and require expiry of the hidden HWND.
    end = time.monotonic() + 4
    while hwnd := user.FindWindowW("STATIC", "CyberHand cursor"):
        assert not cursor_presented(hwnd), "visible cursor between actions"
        assert time.monotonic() < end, "unused cursor window did not expire"
        time.sleep(.04)

    # A bridge owns its mapped window across replies and over the ordinary
    # expiry deadline. EOF must release both the presentation and the lease.
    with connection(binary, env) as send:
        assert send("wait", "0")["status"] == "ok"
        hwnd = user.FindWindowW("STATIC", "CyberHand cursor")
        assert hwnd and cursor_presented(hwnd)
        assert send("pointer")["status"] == "ok"
        end = time.monotonic() + 2.2
        while time.monotonic() < end:
            assert cursor_presented(hwnd), "connected cursor disappeared"
            time.sleep(.04)
        assert send("wait", "0")["status"] == "ok" and cursor_presented(hwnd)
    end = time.monotonic() + 2
    while cursor_presented(hwnd):
        assert time.monotonic() < end, "cursor survived disconnect"
        time.sleep(.01)
    assert invoke(binary, env, "--once", "--no-cursor", "wait", "0")["status"] == "ok"


def check_annotation_target(binary, env):
    """A visible overlay is a real HWND but must not become a UIA target."""
    if os.name != "nt":
        return
    import ctypes as c
    user = c.windll.user32
    user.FindWindowW.restype = c.c_void_p
    user.FindWindowW.argtypes = [c.c_wchar_p, c.c_wchar_p]
    user.CreateWindowExW.restype = c.c_void_p
    title = "CyberHand annotations"
    mark = invoke(binary, env, "annotate", "arrow", "35", "45", "85", "70")
    twin = None
    try:
        hwnd = user.FindWindowW("STATIC", title)
        assert hwnd and cursor_presented(hwnd)
        # A same-class, same-title window must remain discoverable. Create
        # the fixture offscreen and without activation or a taskbar entry.
        twin = user.CreateWindowExW(0x08000080, "STATIC", title, 0x90000000,
                                    -30000, -30000, 1, 1, None, None, None, None)
        assert twin and cursor_presented(twin)
        # Observe from a third process so an in-process handle list cannot pass.
        reply = invoke(binary, env, "--once", "--input", "accessibility", "--no-cursor", "list-windows")
        matches = [w["id"] for w in reply["data"]["windows"] if w["title"] == title]
        assert not any(key.endswith(f"-{hwnd:x}") for key in matches)
        assert any(key.endswith(f"-{twin:x}") for key in matches)
        assert cursor_presented(hwnd)
    finally:
        if twin:
            user.DestroyWindow(c.c_void_p(twin))
        invoke(binary, env, "--session", mark["session"], "annotate", "clear")


def exercise(binary):
    with tempfile.TemporaryDirectory(prefix="cyberhand-ipc-") as name:
        root = Path(name)
        env = environment(root)
        work = root / "client work"
        temp = root / "client temp"
        work.mkdir()
        temp.mkdir()
        client = dict(env, TMP=str(temp), TEMP=str(temp), TMPDIR=str(temp), CODEX_THREAD_ID="thread-a")
        first = invoke(binary, client, "screenshot", cwd=work)
        assert first["execution"] == "once"
        sid = first["session"]
        other = dict(client, CODEX_THREAD_ID="thread-b")
        with service(binary, dict(env, CODEX_THREAD_ID="launcher", CYBERHAND_SESSION="not-a-session")):
            isolated = dict(env, CYBERHAND_HOME=str(root / "other"))
            assert not invoke(binary, isolated, "daemon", "status")["running"]
            if os.name != "nt":
                # Xwayland and X11 may present the same DISPLAY. A client
                # must never inherit another session's input assumptions.
                other_session = dict(env, WAYLAND_DISPLAY="private-test-socket")
                assert not invoke(binary, other_session, "daemon", "status")["running"]
                # File managers may append the optional screen number
                # when launching a client on the very same X display.
                display = env["DISPLAY"].removesuffix(".0")
                if display.rsplit(":", 1)[-1].isdigit():
                    same = dict(env, DISPLAY=display + ".0")
                    separate = dict(env, DISPLAY=display + ".1")
                    assert invoke(binary, same, "daemon", "status") == invoke(binary, env, "daemon", "status")
                    assert not invoke(binary, separate, "daemon", "status")["running"]
            assert invoke(binary, client, "--once", "--session", sid, "screenshot")["execution"] == "once"
            b = invoke(binary, client, "--continue", "screenshot")
            assert b["session"] == sid and b["execution"] == "daemon"
            assert Path(b["path"]).is_relative_to(temp)
            assert Path(b["path"]).read_bytes().startswith(b"\xff\xd8")
            check_idle_cursor(binary, client)
            check_annotation_target(binary, env)
            invoke(binary, other, "--continue", "screenshot", cwd=work, fail=True)
            # An unidentified client must resume from its own working directory.
            c = invoke(binary, env, "screenshot", cwd=work)
            assert invoke(binary, env, "--continue", "screenshot", cwd=work)["session"] == c["session"]
            invoke(binary, env, "--continue", "screenshot", cwd=temp, fail=True)
            with connection(binary, client, cwd=work) as send:
                saved = send("--session", sid, "screenshot", "--output", "new shot.jpg")
                assert saved["status"] == "ok", saved.get("error", saved["status"])
                assert saved["execution"] == "daemon" and Path(saved["path"]) == work / "new shot.jpg"
                original = Path(saved["path"]).read_bytes()
                assert send("--session", sid, "screenshot", "new shot.jpg")["status"] == "error"
                assert original == Path(saved["path"]).read_bytes()
                inline = send("--continue", "screenshot", "--base64")
                assert "path" not in inline and base64.b64decode(inline["jpeg_base64"], validate=True)[:2] == b"\xff\xd8"
                for invalid in [("daemon", "stop"), ("connect",), ("exec", "text"),
                                ("--once", "screenshot"), ("move", "-2147483648", "0"), ()]:
                    assert send(*invalid)["status"] == "error", invalid
                # The line limit and serialized request limit differ by the
                # session and origin metadata. Neither error poisons the pipe.
                limit = 512 * 1024
                assert "line too long" in send("text", "a" * limit)["error"]
                assert "request too large" in send("text", "b" * (limit - 32))["error"]
                assert send("--session", sid, "wait", "0")["status"] == "ok"
                # Settings remain user-owned and live for already connected clients.
                cfg = root / "config.json"
                cfg.write_text(json.dumps({"cursor": {"required": True}}))
                assert "required" in send("--no-cursor", "screenshot")["error"]
                cfg.write_text(json.dumps({"cursor": {"enabled": False}}))
                assert send("screenshot")["cursor"] is False
                assert send("--session", sid, "screenshot")["session"] == sid

            def check_status(_):
                return invoke(binary, env, "daemon", "status")["pid"]

            with ThreadPoolExecutor(max_workers=5) as pool:
                assert len(set(pool.map(check_status, range(10)))) == 1
            log = (root / "sessions" / (sid + ".jsonl")).read_text(encoding="utf-8")
            assert "jpeg_base64" not in log and "new shot.jpg" not in log
            # Stop during a real operation. The lost reply is never retried
            # locally, and success of stop means the physical lease is free.
            marker = root / "sessions" / (sid + ".cursor")
            previous = marker.read_bytes()
            with ThreadPoolExecutor(max_workers=1) as pool:
                waiting = pool.submit(invoke, binary, client, "--session", sid, "wait", "10000", fail=True)
                deadline = time.monotonic() + 4
                while marker.read_bytes() == previous and time.monotonic() < deadline:
                    time.sleep(.01)
                assert not waiting.done() and marker.read_bytes() != previous
                # Read-only display discovery must remain available even
                # while another client owns the physical keyboard and mouse.
                listing = invoke(binary, env, "list-displays")
                assert listing["data"]["displays"] and "session" not in listing
                # Even a client naming the locked task can observe the real
                # pointer without changing its history or drawing a cursor.
                observed = invoke(binary, client, "--session", sid, "pointer")
                assert "session" not in observed and not observed["cursor"]
                assert len(observed["data"]["at"]) == 2
                assert not waiting.done()
                assert not invoke(binary, env, "daemon", "stop")["running"]
                assert "response lost" in waiting.result(timeout=3)["error"]
                assert invoke(binary, client, "--once", "--session", sid, "screenshot")["execution"] == "once"
        last = invoke(binary, client, "--continue", "screenshot")
        assert last["execution"] == "once" and last["session"] == sid
        print(json.dumps(dict(platform=sys.platform, lifecycle="ok", sessions="ok",
                              screenshots="ok", cursor_policy="ok", bridge="ok", shutdown="ok")))


if __name__ == "__main__":
    exercise(str(Path(sys.argv[1]).resolve()))
