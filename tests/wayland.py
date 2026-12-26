"""Exercise an isolated release executable on a private headless Sway desktop.

Requires Sway, GTK 4, PyGObject, Pycairo and Pillow on the test host. Only
the fixture has a PATH. No outside compositor or session bus is inherited.
"""
import argparse
import base64
from contextlib import contextmanager
import io
import json
import math
import os
from pathlib import Path
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time

from PIL import Image
from benchmark import log, observe_idle, resources
from resident import connection, invoke, service


def window():
    """Report events as delivered by GTK, independently of the CLI reply."""
    import gi
    gi.require_version("Gtk", "4.0")
    gi.require_version("Gdk", "4.0")
    from gi.repository import Gdk, GLib, Gtk

    loop = GLib.MainLoop()
    win = Gtk.Window(title="Wayland input fixture")
    win.set_decorated(False)
    view = Gtk.DrawingArea()
    monitors = {m.get_connector(): m for m in Gdk.Display.get_default().get_monitors()}
    dual = len(monitors) == 2

    def painted(_, clock, width, height):
        # The drawing callback runs before GTK commits the surface. Wait
        # for the next frame clock tick before allowing a first capture.
        print("size", width, height)
        return GLib.SOURCE_REMOVE

    def draw(area, context, width, height):
        for x, y, rgb in [(0, 0, (1, 0, 0)), (1, 0, (0, 1, 0)),
                          (0, 1, (0, 0, 1)), (1, 1, (1, 1, 0))]:
            context.set_source_rgb(*rgb)
            context.rectangle(x * width / 2, y * height / 2, width / 2, height / 2)
            context.fill()
        area.add_tick_callback(painted, width, height)

    def clicks(area, prefix=""):
        click = Gtk.GestureClick()
        for kind in ("pressed", "released"):
            click.connect(kind, lambda _, n, x, y, k=kind: print(prefix + k, x, y))
        area.add_controller(click)

    view.set_draw_func(draw)
    clicks(view, "HEADLESS-1 " if dual else "")
    motion = Gtk.EventControllerMotion()
    motion.connect("enter", lambda _, x, y: print("enter", x, y))
    view.add_controller(motion)
    scroll = Gtk.EventControllerScroll.new(Gtk.EventControllerScrollFlags.BOTH_AXES)
    scroll.connect("scroll", lambda _, x, y: print("scroll", x, y) or True)
    view.add_controller(scroll)
    keys = Gtk.EventControllerKey()
    keys.connect("key-pressed", lambda _, key, code, mods: print(
        "key", Gdk.keyval_to_unicode(key), int(mods & Gdk.ModifierType.CONTROL_MASK)))
    win.add_controller(keys)
    win.set_child(view)
    if dual:
        win.fullscreen_on_monitor(monitors["HEADLESS-1"])
    else:
        win.fullscreen()
    win.present()
    other = Gtk.Window(title="Other window")
    other.set_decorated(False)
    if dual:
        # Bind each event log to its own fullscreen surface. The two
        # screenshots can share a desktop pixel but use different scales.
        second = Gtk.DrawingArea()
        second.set_draw_func(draw)
        clicks(second, "HEADLESS-2 ")
        other.set_child(second)
        other.fullscreen_on_monitor(monitors["HEADLESS-2"])
        other.present()
    else:
        # Show another tiled toplevel only after measuring the full output.
        # Sway keeps keyboard focus there until a press activates the canvas.
        other.set_child(Gtk.Entry())

    def command(*_):
        if sys.stdin.readline().strip() == "split":
            win.unfullscreen()
            other.present()
            return True
        loop.quit()
        return False

    GLib.io_add_watch(sys.stdin, GLib.IO_IN | GLib.IO_HUP, command)
    loop.run()


def wait_for(observe, process):
    end = time.monotonic() + 5
    while not (result := observe()):
        assert process.poll() is None, ("fixture exited", process.returncode)
        assert time.monotonic() < end, "timed out waiting for fixture"
        time.sleep(.01)
    return result


@contextmanager
def desktop(root, overlap=False):
    # Sway creates both sockets under the new private directory. The only
    # management request sent to it is exit. Every desktop action under
    # test goes through the CLI or the in-process Rust library.
    config = root / "sway.conf"
    outputs = ["output HEADLESS-1 mode 1280x800 position 0 0 scale 1"]
    if overlap:
        outputs = ["output HEADLESS-1 mode 1280x800 position 0 0 scale 2",
                   "output HEADLESS-2 mode 1280x800 position 600 0 scale 1"]
    config.write_text("xwayland disable\nswaybg_command -\ndefault_border none\nfocus_follows_mouse no\n"
                      + "\n".join(outputs) + "\n")
    env = dict(HOME=str(root), XDG_RUNTIME_DIR=str(root), XDG_SESSION_TYPE="wayland",
               XDG_CURRENT_DESKTOP="sway", PATH=os.environ["PATH"], LANG="C.UTF-8",
               WLR_BACKENDS="headless", WLR_HEADLESS_OUTPUTS=str(len(outputs)), WLR_RENDERER="pixman",
               WLR_LIBINPUT_NO_DEVICES="1", GTK_A11Y="none", GDK_BACKEND="wayland",
               GSK_RENDERER="cairo", GSETTINGS_BACKEND="memory")
    with subprocess.Popen(["sway", "-c", config], env=env, cwd=root) as compositor:
        try:
            def socket():
                return next((p for p in root.glob("wayland-*") if p.is_socket()), None)
            env["WAYLAND_DISPLAY"] = wait_for(socket, compositor).name
            events = root / "events"
            with events.open("w") as out, subprocess.Popen(
                    [sys.executable, "-u", Path(__file__).resolve(), "--window"],
                    stdin=subprocess.PIPE, stdout=out, env=env, cwd=root) as app:
                try:
                    def received(event):
                        try:
                            wait_for(lambda: event in events.read_text().splitlines(), app)
                        except AssertionError as error:
                            raise AssertionError((event, events.read_text())) from error
                    received("size 1280 800")
                    if overlap:
                        received("size 640 400")
                    def split():
                        app.stdin.write(b"split\n")
                        app.stdin.flush()
                        received("size 640 800")

                    yield dict(env, CYBERHAND_HOME=str(root / "profile"), PATH=""), received, split
                finally:
                    app.stdin.close()
                    app.wait(timeout=5)
        finally:
            if compositor.poll() is None:
                ipc = next(root.glob(f"sway-ipc.*.{compositor.pid}.sock"))
                # Sway can close the IPC socket before replying to exit.
                # Check the process itself rather than the missing reply.
                subprocess.run(["swaymsg", "-s", ipc, "exit"], env=env, timeout=5, capture_output=True)
                assert compositor.wait(timeout=5) == 0


def annotation(binary, env, click):
    # The independent observer and the board's own capture must agree on
    # every edge of the visible surface, even at fractional logical offsets.
    def row(once):
        reply = invoke(binary, env, *(["--once"] if once else []), "--display", "HEADLESS-1",
                       "screenshot", "--region", "300", "200", "256", "64", "--base64")
        image = Image.open(io.BytesIO(base64.b64decode(reply["jpeg_base64"])))
        return [300+x for x in range(image.width) if image.getpixel((x, 22))[1] > 128]

    with service(binary, env):
        drawing = invoke(binary, env, "--display", "HEADLESS-1", "annotate", "rect",
                         "323", "203", "407", "249", "--fill", "--color", "#ffffff")
        def edit(*args):
            return invoke(binary, env, "--session", drawing["session"], "annotate", *args)

        # Odd physical edges expose the common one-pixel shift at 2x.
        assert row(True) == list(range(323, 407))
        assert row(False) == list(range(323, 407))
        assert row(True) == list(range(323, 407))
        click()
        edit("move", "100", "0", "--layer", "main")
        assert row(True) == list(range(423, 507))
        edit("stash")
        assert not row(True)
        assert not row(False)
        edit("restore")
        assert row(True) == list(range(423, 507))
        edit("clear")
        assert not row(True)


def exercise(binary, env, received):
    def once(*args):
        reply = invoke(binary, env, "--once", *args)
        assert reply["status"] == "ok" and not reply["cursor"], reply
        return reply

    def image(*args):
        reply = once("screenshot", *args, "--base64")
        pixels = Image.open(io.BytesIO(base64.b64decode(reply["jpeg_base64"])))
        assert pixels.size == (reply["width"], reply["height"])
        return pixels

    assert once("list-displays")["data"]["displays"] == [
        dict(id="HEADLESS-1", width=1280, height=800, primary=True, origin=[0, 0])]
    # GTK can signal draw before publishing its first surface buffer.
    deadline = time.monotonic() + 4
    while (frame := image()).getpixel((320, 200))[0] < 240:
        assert time.monotonic() < deadline, "missing first GTK frame"
    for x, y, rgb in [(320, 200, (255, 0, 0)), (960, 200, (0, 255, 0)),
                      (320, 600, (0, 0, 255)), (960, 600, (255, 255, 0))]:
        assert max(abs(c - e) for c, e in zip(frame.getpixel((x, y)), rgb)) <= 4
    crop = image("--region", "691", "492", "31", "17")
    assert crop.size == (31, 17) and crop.getpixel((0, 0))[2] < 4
    invoke(binary, env, "--once", "screenshot", "--region", "1279", "0", "2", "1",
           "--base64", fail=True)

    def through_ink():
        once("click", "360", "222")
        received("pressed 360.0 222.0")
        received("released 360.0 222.0")

    annotation(binary, env, through_ink)

    # A headless seat has no physical devices. Query the compositor while
    # the virtual pointer is alive, before the single-action client exits.
    with subprocess.Popen([binary, "use", "--once", "click", "371", "298",
                           "--duration-ms", "600"], stdout=subprocess.PIPE, env=env) as held:
        try:
            received("pressed 371.0 298.0")
        except AssertionError as error:
            raise AssertionError(held.communicate(timeout=3)) from error
        # The application supplies the cursor image after pointer enter.
        # Wait for the compositor to publish it on the new headless seat.
        time.sleep(.1)
        assert once("pointer")["data"]["at"] == [371, 298]
        assert held.wait(timeout=3) == 0
    received("released 371.0 298.0")
    once("drag", "474", "331", "722", "566")
    received("pressed 474.0 331.0")
    received("released 722.0 566.0")
    once("--display", "HEADLESS-1", "scroll", "0", "1")
    received("scroll 0.0 1.0")
    once("press", "ctrl+a")
    received("key 97 4")
    once("text", "A测🙂")
    for char in "A测🙂":
        received(f"key {ord(char)} 0")

    # Wayland cannot monitor a global stop key. Interrupt the interpreter
    # while the fixture actually has a button down, then resume the exact
    # journal from a new process. No later click may reach the surface.
    code = """
        await tools.computer_use({actions:[
            {type:"wait", ms:0},
            {type:"stroke", points:[[411,312],[411,312]], duration_ms:4000},
            {type:"click", at:[617,312]}
        ]})
    """
    with subprocess.Popen([binary, "run", code], env=env, stdout=subprocess.PIPE) as script:
        try:
            received("pressed 411.0 312.0")
        except AssertionError as error:
            raise AssertionError(script.communicate(timeout=6)) from error
        script.send_signal(signal.SIGINT)
        receipt = json.loads(script.communicate(timeout=3)[0])
        assert script.returncode and receipt["error"] == "interrupted", receipt
        assert receipt["executed"] == 1 and receipt["partial"], receipt
    received("released 411.0 312.0")
    session = receipt["session"]
    reply = json.loads(subprocess.check_output(
        [binary, "run", "--session", session,
         'return (await tools.computer_use({actions:[{type:"click",at:[377,294]}]})).status'],
        env=env, timeout=5))
    assert reply["session"] == session and reply["result"] == "ok", reply
    received("released 377.0 294.0")
    assert "pressed 617.0 312.0" not in (Path(env["HOME"]) / "events").read_text()


def exercise_overlap(binary, root):
    # Both local targets translate to the desktop pixel (820, 310).
    # A scaled virtual pointer must reach different GTK surfaces. Reject
    # an ambiguous move or drag before even a partial press can escape.
    root.mkdir(mode=0o700)
    with desktop(root, overlap=True) as (env, received, _):
        expected = []

        def click(display, pixel, x, y, row=310):
            invoke(binary, env, "--once", "--display", display, "click", str(pixel), str(row))
            for phase in ("pressed", "released"):
                expected.append(f"{display} {phase} {x}.0 {y}.0")
                received(expected[-1])

        annotation(binary, env, lambda: click("HEADLESS-1", 360, 180, 111, 222))
        click("HEADLESS-1", 820, 410, 155)
        for args in [("move", "820", "310"), ("drag", "300", "200", "1500", "200"),
                     ("--display", "HEADLESS-1", "move", "1220", "310"),
                     ("--display", "HEADLESS-2", "move", "10", "155")]:
            reply = invoke(binary, env, "--once", *args, fail=True)
            assert "ambiguous" in reply["error"] or "overlaps" in reply["error"], reply
        click("HEADLESS-2", 220, 220, 310)
        events = (root / "events").read_text().splitlines()
        assert [line for line in events if line.startswith("HEADLESS-")] == expected, events
        log(wayland_overlap="ok", targets=expected)


def measure(binary, env, count, idle):
    # Use the same session and JPEG delivery on both paths. Include
    # process startup in each --once sample. Service CPU excludes the
    # bridge, GTK, the compositor and this test runner.
    sid = invoke(binary, env, "--once", "wait", "0")["session"]

    def series(send, pid=None):
        for command in ("list-displays", "move", "screenshot"):
            times = []
            for i in range(count + 1):
                if pid and i == 1:
                    before = resources(pid)
                args = {"move": [str(111 + i % 2), "222"], "screenshot": ["--base64"]}
                start = time.perf_counter_ns()
                reply = send("--session", sid, command, *args.get(command, []))
                times.append((time.perf_counter_ns() - start) / 1e6)
                assert reply["status"] == "ok" and not reply["cursor"]
            first = times.pop(0)
            usage = {}
            if pid:
                after = resources(pid)
                usage = dict(service_cpu_ms=round(after["cpu_ms"] - before["cpu_ms"], 3),
                             service=after)
            log(mode="connect" if pid else "once", command=command, samples=count,
                first_ms=round(first, 3), median_ms=round(statistics.median(times), 3),
                p95_ms=round(sorted(times)[math.ceil(.95 * count) - 1], 3), **usage)

    series(lambda *args: invoke(binary, env, "--once", *args))
    with service(binary, env) as pid:
        with connection(binary, env) as request:
            series(request, pid)
            time.sleep(1)
            observe_idle(pid, idle, connected=True)
        observe_idle(pid, idle, connected=False)


def main():
    if sys.argv[1:2] == ["--library-tests"]:
        # Cargo runs this script from the package directory. Preserve its
        # test selection, with no host bus, display or executable search path.
        with tempfile.TemporaryDirectory(prefix="cyberhand-wayland-") as tmp:
            with desktop(Path(tmp)) as (env, _, _):
                subprocess.run(sys.argv[2:], env=dict(env, CYBERHAND_TEST_WAYLAND="1"), check=True)
        return

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--samples", type=int, default=0, help="also time this many CLI calls per case")
    parser.add_argument("--idle", type=float, default=5)
    args = parser.parse_args()
    if args.samples < 0 or args.idle < 0:
        parser.error("samples and idle must be non-negative")
    with tempfile.TemporaryDirectory(prefix="cyberhand-wayland-") as tmp:
        root = Path(tmp)
        binary = shutil.copy2(args.binary.resolve(), root / "cyberhand")
        with desktop(root) as (env, received, split):
            exercise(binary, env, received)
            if args.samples:
                measure(binary, env, args.samples, args.idle)
            split()
            invoke(binary, env, "--once", "click", "920", "360")
            invoke(binary, env, "--once", "stroke", "--duration-ms", "350",
                   "131", "212", "295", "450", "398", "577")
            received("pressed 131.0 212.0")
            received("released 398.0 577.0")
            log(wayland="ok", screen=(1280, 800), path=env["PATH"])
        exercise_overlap(binary, root / "overlap")


if __name__ == "__main__":
    window() if sys.argv[1:] == ["--window"] else main()
