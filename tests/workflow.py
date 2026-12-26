"""Edit one native form across input modes, CLI processes and a service stop.

Use --xvfb on a private X server with AT-SPI and a window manager. On an
idle Windows test desktop --interactive permits clicking the fixture's edit
control and typing into it. No real applications or models are required.
"""
from concurrent.futures import ThreadPoolExecutor
import ctypes as c
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from PIL import Image, ImageChops
from resident import connection, environment, invoke, service


def guard_desktop():
    if not __debug__:
        raise SystemExit("The focus and hit-test guards require assertions")
    if os.name == "nt":
        assert "--interactive" in sys.argv[2:]
        info = (c.c_uint32 * 2)(8, 0)
        user = c.windll.user32
        assert user.GetLastInputInfo(c.byref(info))
        age = (c.windll.kernel32.GetTickCount() - info[1]) & 0xffffffff
        assert age > 5000 and not any(user.GetAsyncKeyState(i) < 0 for i in range(1, 255))
    else:
        assert "--xvfb" in sys.argv[2:]
        display = os.environ["DISPLAY"].split(".")[0]
        assert display.startswith(":") and display[1:].isdigit()
        pid = int(Path(f"/tmp/.X{display[1:]}-lock").read_text())
        assert Path(f"/proc/{pid}/exe").resolve().name == "Xvfb"


def exercise(ui, root, pool):
    # Keep native message processing on the fixture thread. Blocking that
    # thread while waiting for a UIA or AT-SPI call would deadlock the test.
    def wait(until, description, seconds=20):
        deadline = time.monotonic() + seconds
        while not until():
            assert time.monotonic() < deadline, f"timed out waiting for {description}"
            ui.pump()
            time.sleep(.002)
        ui.pump()

    def call(fn, *args):
        result = pool.submit(fn, *map(str, args))
        wait(result.done, args[0])
        return result.result()

    env = environment(root)
    launch = lambda *args: invoke(ui.binary, env, *args)
    semantic = ("--input", "accessibility", "--no-cursor")
    if os.name == "nt":
        ui.bind(ui.u, "GetForegroundWindow", ui.ptr)
        ui.bind(ui.u, "GetFocus", ui.ptr)
        hit = ui.bind(ui.u, "WindowFromPoint", ui.ptr, ui.w.POINT)
        # Place the form away from the usual foreground window. A visible
        # top-level window can still be covered by another topmost window.
        width, height = (ui.u.GetSystemMetrics(i) for i in (0, 1))
        assert ui.u.SetWindowPos(ui.ptr(ui.window), None, max(0, width - 670),
                                 max(0, height - 430), 0, 0, 0x15)
    ui.reference()
    initial = ui.state()
    result = call(launch, "--once", *semantic, "--app", ui.title, "list-windows")
    target, = [w for w in result["data"]["windows"] if w["title"] == ui.title]
    sid = result["session"]
    task = ("--session", sid)
    controls = (*task, *semantic, "--window-id", target["id"])
    start = "Form-2718"
    # Win32 EDIT stores UTF-16. Verify that long input with surrogate pairs
    # survives actual keyboard events, UIA readback and a process restart.
    suffix = "-reviewed" + ("行Test42𐐷" * 128 if os.name == "nt" else "")
    with service(ui.binary, env):
        with connection(ui.binary, env) as send:
            def step(*args):
                reply = call(send, *args)
                assert reply["status"] == "ok" and reply["session"] == sid, reply.get("error")
                return reply["data"] if "data" in reply else reply

            tree = step(*controls, "snapshot")
            box, = [n for n in tree["nodes"] if n.get("name") == ui.labels[0] and n.get("ref_id")]
            region = [round(box["bounds"][k]) for k in ("x", "y", "width", "height")]

            def pixels():
                if os.name == "nt":
                    left, top, width, height = region
                    assert (left, top, left + width, top + height) == ui.rect(ui.controls[0])
                    assert hit(ui.w.POINT(left + 8, top + height // 2)) == ui.controls[0], "covered checkbox"
                shot = step(*task, "--no-cursor", "screenshot", "--region", *region)
                assert shot["origin"] == region[:2]
                with Image.open(shot["path"]) as image:
                    assert image.size == tuple(region[2:])
                    return image.convert("RGB")

            before = pixels()
            step(*controls, "check", box["ref_id"])
            wait(lambda: ui.checked() == [True, False], "checkbox state")
            ui.settle()
            diff = ImageChops.difference(before, pixels())
            assert sum(diff.convert("L").histogram()[32:]) >= 5, "unchanged checkbox pixels"
            field, = step(*controls, "find", "--role", "textfield")["nodes"]
            ref = field["ref_id"]
            assert call(launch, *controls, "set-value", ref, start)["execution"] == "daemon"
            wait(lambda: ui.field_value() == start, "semantic edit")
            assert ui.state() == initial, "semantic edit moved the pointer or changed foreground"
            bounds = step(*controls, "read", ref)["node"]["bounds"]
            x, y = [int(bounds[k] + bounds[size] / 2) for k, size in (("x", "width"), ("y", "height"))]

            if os.name == "nt":
                # Only a visible, unobstructed edit control is safe to click.
                guard_desktop()
                assert hit(ui.w.POINT(x, y)) == ui.entry
            step(*task, "click", x, y)
            wait(lambda: ui.state()[:2] == (x, y), "pointer at the edit control", 2)

            def focused():
                if os.name == "nt":
                    assert ui.u.GetForegroundWindow() == ui.window
                    assert ui.u.GetFocus() == ui.entry
                else:
                    assert ui.state()[2]
                assert ui.state()[:2] == (x, y), "unexpected pointer movement"
                assert step(*controls, "read", ref)["node"]["focused"]

            focused()
            # Move focus away and back through the native provider. A no-op
            # that reports success on an already focused field cannot pass.
            refreshed = step(*controls, "snapshot")["nodes"]
            box, = [n for n in refreshed if n.get("name") == ui.labels[0] and n.get("ref_id")]
            field, = [n for n in refreshed if n.get("role") == "textfield"]
            ref = field["ref_id"]
            step(*controls, "focus", box["ref_id"])
            assert step(*controls, "read", box["ref_id"])["node"]["focused"]
            assert not step(*controls, "read", ref)["node"]["focused"]
            step(*controls, "focus", ref)
            focused()
            if os.name == "nt":
                # Both children belong to one top-level window. Checking
                # only the foreground HWND would leave Shift held after
                # the application's own focus change.
                shift = 0x10
                holding = pool.submit(send, *task, "press", "shift", "--duration-ms", "4000")
                wait(lambda: holding.done() or ui.u.GetAsyncKeyState(shift) < 0, "Shift down", 3)
                assert not holding.done()
                assert ui.u.GetForegroundWindow() == ui.window
                focus = ui.bind(ui.u, "SetFocus", ui.ptr, ui.ptr)
                assert focus(ui.controls[0]) == ui.entry
                wait(holding.done, "interrupted key hold", 2)
                result = holding.result()
                assert result["status"] == "error" and "focus" in result["error"], result
                assert ui.u.GetAsyncKeyState(shift) >= 0
                step(*controls, "focus", ref)
                focused()
            step(*task, "press", "end")
            focused()
            step(*task, "text", suffix)
            wait(lambda: ui.field_value() == start + suffix, "keyboard edit")
            assert step(*controls, "read", ref)["node"]["value"] == start + suffix

        # Stop with one action in flight. After the lost response, inspect
        # through a different process before making another change. A wait
        # does not deliver events to a real desktop if the user takes over.
        base = root / "sessions" / sid
        marker = base.with_suffix(".cursor")
        prior = marker.read_bytes()
        pending = pool.submit(invoke, ui.binary, env, *task, "wait", "10000", fail=True)
        wait(lambda: pending.done() or marker.read_bytes() != prior, "active request", 5)
        assert not pending.done()
        assert not call(launch, "daemon", "stop")["running"]
        wait(pending.done, "interrupted client")
        assert "response lost" in pending.result()["error"]
        resumed = call(launch, "--continue", *semantic, "read", ref)
        assert resumed["session"] == sid and resumed["execution"] == "once"
        assert resumed["data"]["node"]["value"] == start + suffix
        assert call(launch, *controls, "set-value", ref, "verified")["session"] == sid
        wait(lambda: ui.field_value() == "verified", "resumed edit")
        if os.name != "nt":
            # Only the disposable X server permits a script to click, type
            # and paint without an independent foreground check in between.
            # Read a reference from the earlier process before using pixels.
            script = """
                const use = tools.computer_use
                const read = async () => (await use({window_id:args.id,
                    actions:[{type:"read",ref:args.ref}]})).data[0].node
                const box = (await read()).bounds
                const at = [Math.floor(box.x + box.width/2), Math.floor(box.y + box.height/2)]
                const region = {at:[10,10],size:[64,64]}
                const before = await use({actions:[
                    {type:"click",at}, {type:"press",key:"end"}, {type:"text",text:"!"}
                ],observe:"screenshot",region})
                await tools.annotate({edits:[
                    {type:"image",screenshot:true,points:[[100,100]]},
                    {type:"rect",points:[[12,12],[70,70]],color:"#e42138",fill:true}
                ]})
                const list = await tools.annotate({edits:[{type:"list"}]})
                const after = await use({observe:"screenshot",region})
                return [(await read()).value, list.stroke_count, before.path, after.path]
            """
            command = [ui.binary, "run", "--no-cursor", *task, "--args",
                       json.dumps(dict(id=target["id"], ref=ref)), script]
            run = pool.submit(subprocess.run, command, capture_output=True, env=env, timeout=20)
            wait(run.done, "scripted form edit and annotated screenshot")
            proc = run.result()
            output = json.loads(proc.stdout)
            assert proc.returncode == 0 and output["session"] == sid, output
            assert output["calls"] == 6 and output["executed"] == 7, output
            value, strokes, before, after = output["result"]
            assert value == ui.field_value() == "verified!" and strokes == 2
            assert before != after
            with Image.open(before) as original, Image.open(after) as painted:
                assert original.size == painted.size == (64, 64)
                pixel = painted.getpixel((32, 32))
                background = original.getpixel((32, 32))
                assert pixel != background
                assert max(abs(a-b) for a, b in zip(pixel, (228, 33, 56))) < 8, pixel

            # On uncomposited X11 the server exposes the covered area
            # before GTK repaints it. Pump the fixture until a fresh CLI
            # process sees the original pixel, even on a fast launch.
            def restored():
                shot = call(launch, *task, "--no-cursor", "screenshot", "--region", 10, 10, 64, 64)
                with Image.open(shot["path"]) as clean:
                    return clean.getpixel((32, 32)) == background

            wait(restored, "original pixels after script annotations close", 1)
        log = base.with_suffix(".jsonl").read_text(encoding="utf-8")
        assert all(value not in log for value in (start, suffix, ui.title))
        assert len(list(base.parent.glob("*.jsonl"))) == 1
        print("Verified native checkbox pixels, mixed-mode editing, interruption and recovery.")


if __name__ == "__main__":
    guard_desktop()
    # Reuse the native form without launching its independent test suite.
    import accessibility
    with tempfile.TemporaryDirectory() as directory, ThreadPoolExecutor(max_workers=2) as workers:
        exercise(accessibility, Path(directory), workers)
