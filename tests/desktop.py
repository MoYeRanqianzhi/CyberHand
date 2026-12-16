"""Exercise the real CLI against a disposable Tk window on Windows or X11.

Use an idle interactive desktop or xvfb-run. No screenshots leave the process.
The window checks delivered events, independent of CLI exit status.
"""
import base64
import ctypes
from http.server import BaseHTTPRequestHandler, HTTPServer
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

binary = str(Path(sys.argv[1]).resolve())
if os.name == "nt":
    ctypes.windll.user32.SetProcessDPIAware()
window = tk.Tk()
window.title("CyberHand input test")
window.geometry("480x300+40+40")
window.attributes("-topmost", True)
field = tk.Entry(window, font=("Arial", 14))
field.place(x=20, y=20, width=430, height=50)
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
        self.server.counts.append(data.count(b"data:image/jpeg;base64,"))
        if len(self.server.counts) == 1:
            action = {"type": "screenshot"}
        elif len(self.server.counts) == 2:
            action = {"type": "handoff", "text": "Please verify the test entry"}
        elif b"Please verify the test entry" in data and b"direct" in data:
            action = {"type": "done", "text": "resumed"}
        else:
            action = {"type": "handoff", "text": "missing history"}
        response = {"choices": [{"message": {"content": json.dumps(action)}}]}
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(response).encode())


def exercise():
    try:
        with tempfile.TemporaryDirectory() as store:
            env = dict(os.environ, CYBERHAND_HOME=store)
            env.pop("CYBERHAND_SESSION", None)

            def call(*args, fail=False):
                p = subprocess.run([binary, *map(str, args)], env=env,
                                   creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
                                   capture_output=True, timeout=12)
                result = json.loads(p.stdout)
                assert (p.returncode != 0) == fail, (args, result, p.stderr)
                return result

            def direct(*args, fail=False):
                return call("direct", *args, fail=fail)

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

            shot = direct("screenshot")
            data = base64.b64decode(shot["jpeg_base64"], validate=True)
            assert data.startswith(b"\xff\xd8") and data.endswith(b"\xff\xd9")
            task = shot["session"]
            file = Path(store) / "shot.jpg"
            direct("--session", task, "screenshot", file)
            original = file.read_bytes()
            direct("--session", task, "screenshot", file, fail=True)
            assert original == file.read_bytes()
            x, y = field.winfo_rootx() + 30, field.winfo_rooty() + 20
            assert window.winfo_containing(x, y) == field
            if os.name == "nt":
                # A newly started background program may have no foreground
                # permission. Only click if the OS hit test finds our field.
                user = ctypes.windll.user32
                under = user.WindowFromPoint(ctypes.c_int64((y << 32) | x))
                owner = ctypes.c_ulong()
                user.GetWindowThreadProcessId(under, ctypes.byref(owner))
                assert owner.value == os.getpid(), "test field is covered"
            assert direct("--continue", "click", x, y)["session"] == task
            active()
            assert window.focus_get() == field
            direct("--continue", "text", "CyberHand 42!")
            time.sleep(0.1)
            assert field.get() == "CyberHand 42!", repr(field.get())
            active()
            direct("--continue", "press", "home")
            active()
            direct("--continue", "press", "shift+end")
            time.sleep(0.1)
            assert field.selection_present()
            active()
            direct("--continue", "text", "Test")
            active()
            direct("--continue", "press", "enter")
            time.sleep(0.1)
            assert field.get() == "Test", repr(field.get())
            x, y = pad.winfo_rootx() + 30, pad.winfo_rooty() + 30
            active()
            assert window.winfo_containing(x, y) == pad
            direct("--continue", "drag", x, y, x+95, y+40)
            direct("--continue", "scroll", 0, 1)
            time.sleep(0.1)
            assert all(k in events for k in ("<ButtonPress-1>", "<ButtonRelease-1>",
                                               "<B1-Motion>", "<Return>")), events
            assert "<MouseWheel>" in events or "<Button-5>" in events, events
            log = (Path(store) / "sessions" / (task + ".jsonl")).read_text()
            assert "CyberHand 42!" not in log and "jpeg_base64" not in log
            assert direct("screenshot")["session"] != task
            with HTTPServer(("127.0.0.1", 0), LocalModel) as server:
                server.counts = []
                model = dict(model="gpt-6.1-terra", supports_skydive=False,
                             image_url=f"http://127.0.0.1:{server.server_port}/chat/completions")
                config = dict(default="test", models={"test": model})
                (Path(store) / "config.json").write_text(json.dumps(config))
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    call("run", "--skydive", "test", fail=True)
                    result = call("run", "--vision", "on-demand", "inspect")
                    assert result["status"] == "handoff", result
                    task = result["session"]
                    assert direct("--continue", "screenshot")["session"] == task
                    final = call("run", "--session", task, "--vision", "single", "continue")
                    assert final["status"] == "done" and final["session"] == task, final
                    assert server.counts == [0, 1, 1], server.counts
                finally:
                    server.shutdown()
                    thread.join()
            print(json.dumps(dict(platform=sys.platform, width=shot["width"],
                                  height=shot["height"], jpeg_bytes=len(data),
                                  text=field.get(), received=sorted(set(events)),
                                  handoff=final["message"], images=server.counts)))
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
