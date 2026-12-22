"""Check GTK selection, protected controls and draft delivery on a private Xvfb.

Requires a window manager, GTK 3 and a private D-Bus session with AT-SPI.
The application's hidden PRIMARY owner is deliberately outside its window.
Only CyberHand sends input. The two fields contain generated test data.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
import tempfile
import threading
import time

from harness import Question, ThreadingHTTPServer, Xvfb, until
from resident import connection, environment, service


def exercise(root, server, app, desk, send):
    (root / "config.json").write_text(json.dumps(
        {"agent": {"model": "local/test", "effort": "high", "shell": False}}))
    (root / "models.json").write_text(json.dumps({"providers": {"local": {
        "base_url": f"http://127.0.0.1:{server.server_port}/v1",
        "models": [{"id": "test", "efforts": ["low", "high"]}]}}}))
    env = dict(environment(root), HOME=str(root), NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
    process = subprocess.Popen([app, "--background"], env=env, cwd=root)

    def control(*cmd, startup=False, error=None):
        reply = subprocess.run([app, *cmd], capture_output=True, timeout=12, env=env)
        data = json.loads(reply.stdout)
        if startup and data.get("error") == "not_running":
            return None
        assert data.get("error") == error and bool(reply.returncode) == bool(error), (cmd, data)
        return data

    def press(key):
        receipt = send("--no-cursor", "press", key)
        assert receipt["status"] == "ok", receipt

    def quote():
        assert desk.foreground() == desk.baseline
        press("alt+q")
        until(lambda: desk.focused(process.pid, "CyberHand Harness"), "selection did not return")

    try:
        start = until(lambda: control("status", startup=True), "listener did not start")
        assert start["pid"] == process.pid and not start["visible"]
        control("shortcut", "quote", "alt+q", "--temporary")
        press("end")
        for _ in "蓝✓":
            press("shift+left")
        until(lambda: desk.lib.XGetSelectionOwner(desk.display, 1), "missing PRIMARY")
        assert desk.lib.XGetSelectionOwner(desk.display, 1) != desk.baseline
        quote()
        assert server.pending.empty()
        control("send", "--draft")
        turn = server.pending.get(timeout=10)
        turn.finish("read")
        assert turn.payload["messages"][-2]["content"] == [{"type": "text", "text": "“蓝✓”"}]
        until(lambda: not control("status")["active"], "response did not finish")
        until(lambda: desk.foreground() == desk.baseline, "editor kept the keyboard")
        # Collapsing the range must never quote the old highlight or the
        # entire editable value just because the field still has focus.
        press("end")
        quote()
        control("send", "--draft", error="draft_unavailable")
        control("hide")
        until(lambda: desk.foreground() == desk.baseline, "empty selection kept the keyboard")
        press("tab")
        press("ctrl+a")
        field, = send("--input", "accessibility", "--no-cursor", "find", "--focused")["data"]["nodes"]
        assert field.get("password"), field
        quote()
        control("send", "--draft", error="draft_unavailable")
        assert server.pending.empty(), "protected data left the editor"
        print("GTK hidden PRIMARY owner, Unicode range, empty and protected fields passed")
    finally:
        if process.poll() is None and control("status")["pid"] == process.pid:
            control("quit")
            assert process.wait(timeout=10) == 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("app", type=Path)
    parser.add_argument("--xvfb", action="store_true", required=True)
    args = parser.parse_args()
    if (not __debug__ or sys.platform != "linux" or not os.getenv("DBUS_SESSION_BUS_ADDRESS")
            or "xvfb-run." not in os.environ.get("XAUTHORITY", "")):
        parser.error("use an isolated Xvfb with a private D-Bus session and assertions")
    desk = Xvfb()
    import accessibility as gui
    protected = gui.gtk.gtk_entry_new()
    gui.add(gui.box, protected)
    gui.bind(gui.gtk, "gtk_entry_set_visibility", None, gui.ptr, gui.integer)(protected, 0)
    set_text = gui.bind(gui.gtk, "gtk_entry_set_text", None, gui.ptr, gui.string)
    set_text(gui.entry, "unselected 蓝✓".encode())
    set_text(protected, gui.protected.encode())
    gui.gtk.gtk_widget_show_all(gui.window)
    gui.bind(gui.gtk, "gtk_widget_grab_focus", None, gui.ptr)(gui.entry)
    gui.settle()
    assert gui.active(gui.window)
    desk.baseline = desk.foreground()
    cli = args.cli.resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Question) as http:
        http.pending = Queue()
        http_thread = threading.Thread(target=http.serve_forever, daemon=True)
        http_thread.start()
        driver = environment(tmp)
        try:
            with service(cli, driver), connection(cli, driver) as send, ThreadPoolExecutor(1) as pool:
                job = pool.submit(exercise, Path(tmp), http, args.app.resolve(strict=True), desk, send)
                while not job.done():
                    gui.pump()
                    time.sleep(.002)
                job.result()
        finally:
            http.shutdown()
            http_thread.join()
