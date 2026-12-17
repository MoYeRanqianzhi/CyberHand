"""Draw in a real Tk canvas on a private 1600x900 Xvfb server.

The board paints only the events delivered to its window. Both the event
stream and a fresh screenshot must agree with the requested trajectory.
"""
from concurrent.futures import ThreadPoolExecutor
import base64
import io
import json
import math
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import tkinter as tk

from PIL import Image
from displays import xvfb
from resident import connection, environment, invoke, service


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

    def record(kind, event):
        point = (event.x_root, event.y_root)
        if kind == "move" and events:
            canvas.create_line(*events[-1][1], *point, fill=ink, width=7, capstyle=tk.ROUND)
        events.append((kind, point, event.time, event.num))

    canvas.bind("<ButtonPress>", lambda e: record("down", e))
    canvas.bind("<B1-Motion>", lambda e: record("move", e))
    canvas.bind("<ButtonRelease>", lambda e: record("up", e))

    def pump(until):
        # Tk compresses pending motion events when its main loop is blocked.
        # Pump on the owner thread while the CLI runs in a different process.
        limit = time.monotonic() + 15
        while not until():
            assert time.monotonic() < limit, events[-4:]
            window.update()
            time.sleep(.001)
        window.update()

    def launch(*args):
        return invoke(binary, env, *args)

    def draw(send, points, duration, mode):
        events.clear()
        args = ["stroke", "--duration-ms", str(duration), *(str(n) for p in points for n in p)]
        result = worker.submit(send, *args)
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
        elapsed = (events[-1][2] - events[0][2]) % 2**32
        assert duration - 10 <= elapsed <= duration + 500, (duration, elapsed)
        print(mode, len(points), "vertices", len(events)-2, "moves", elapsed, "ms", flush=True)

    def interrupt(how):
        events.clear()
        with subprocess.Popen([binary, "use", "stroke", "--duration-ms", "4000",
                               "100", "790", "100", "790", "1300", "790"],
                              env=env, stdout=subprocess.PIPE) as running:
            pump(lambda: events and events[0][0] == "down")
            started = time.monotonic()
            if how == "takeover":
                canvas.event_generate("<Motion>", warp=True, x=210, y=812)
            elif how == "cancel":
                running.send_signal(signal.SIGINT)
            else:
                # Replace the output during the held pause. All target pixels
                # are still valid root coordinates, but the old screen is gone.
                xvfb()
            pump(lambda: running.poll() is not None and any(e[0] == "up" for e in events))
            response = json.loads(running.stdout.read())
            assert [e[0] for e in events].count("up") == 1
            assert all(e[1][0] < 300 for e in events), events[-4:]
            if how == "takeover":
                assert response["status"] == "handoff" and window.winfo_pointerxy() == (210, 812)
            else:
                expected = "interrupted" if how == "cancel" else "display changed"
                assert running.returncode and expected in response["error"], response
            elapsed = time.monotonic() - started
            assert elapsed < 1, (how, elapsed)
            print(how, "released after", round(elapsed * 1000), "ms", flush=True)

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
        draw(launch, star, 720, "once")
        with service(binary, env), connection(binary, env) as send:
            ink = colors[1]
            draw(launch, loop, 1024, "daemon")
            ink = colors[2]
            draw(send, flower, 1920, "connect")
            window.update()
            shot = send("--no-cursor", "screenshot", "--base64")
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
            events.clear()
            previous = window.winfo_pointerxy()
            bad = send("stroke", "--duration-ms", "80", "100", "780", "500", "780", "1600", "800")
            window.update()
            assert "outside display" in bad["error"] and not events and window.winfo_pointerxy() == previous
            for args, button, count, end in [
                (["double", "220", "770", "right"], 3, 2, (220, 770)),
                (["drag", "240", "770", "360", "770", "middle"], 2, 1, (360, 770)),
                (["scroll", "0", "1", "--at", "600", "790"], 5, 1, (600, 790)),
            ]:
                events.clear()
                assert send(*args)["status"] == "ok"
                window.update()
                assert [e[3] for e in events if e[0] == "down"] == [button]*count, events
                assert window.winfo_pointerxy() == end
            for how in ("takeover", "cancel", "layout"):
                interrupt(how)
                assert send("wait", "1")["status"] == "ok"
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
    window.destroy()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="cyberhand-gestures-") as home:
        exercise(str(Path(sys.argv[1]).resolve()), environment(home))
