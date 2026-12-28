"""Check native inline picker frames and their idle cost in private Sway.

The same prerequisites as wayland.py apply. All input and observations
use the isolated CyberHand CLI. No host desktop or model is required.
"""
import argparse
import base64
import io
import json
import math
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import uuid

from PIL import Image, ImageChops
from benchmark import log, observe_idle
from harness import command_navigation
from resident import connection, service
from wayland import desktop, wait_for


def exercise(cli, app, env, seconds, navigation):
    profile = Path(env["CYBERHAND_HOME"])
    profile.mkdir()
    models = {"providers": {"local": {"base_url": "http://127.0.0.1:9/v1",
                                      "models": [{"id": "test"}]}}}
    (profile / "models.json").write_text(json.dumps(models))
    (profile / "config.json").write_text('{"agent":{"model":"local/test","shell":false}}')
    (profile / "app.json").write_text("{}")

    def status():
        result = subprocess.run([app, "status"], env=env, capture_output=True, timeout=8)
        return json.loads(result.stdout) if result.returncode == 0 else {}

    with service(cli, env), connection(cli, env) as send, \
            subprocess.Popen([app], env=env, cwd=profile) as proc:
        def request(*args):
            result = send("--no-cursor", *args)
            assert result["status"] == "ok", result.get("error")
            return result

        def image():
            # The 1280 x 800, scale-one fixture puts the entire popup
            # below the animated editor. Exclude the caret and logo.
            reply = request("screenshot", "--region", "360", "455", "560", "345", "--base64")
            return Image.open(io.BytesIO(base64.b64decode(reply["jpeg_base64"]))).convert("RGB")

        def idle(stage):
            if seconds:
                time.sleep(.5)
                log(command_panel=stage)
                observe_idle(proc.pid, seconds, connected=False)

        try:
            wait_for(lambda: status().get("visible"), proc)
            idle("closed")
            base = image()

            def changed(frame, old, threshold=20):
                # JPEG blocks can ring around the edges. Ignore small
                # changes and allow a margin on the bottom scanline.
                return ImageChops.difference(frame, old).convert("L").point(
                    lambda p: 255 if p >= threshold else 0)

            def expect(bottom):
                def ready():
                    frame = image()
                    bounds = changed(frame, base).getbbox()
                    if not bottom:
                        return frame if bounds is None else None
                    if bounds and abs(bounds[3] - bottom) <= 14 and bounds[2] - bounds[0] > 400:
                        return frame
                return wait_for(ready, proc)

            request("press", "/")
            root = expect(304)
            idle("full")
            # Same geometry, different selected row. A cached surface
            # must change even before any text or size changes arrive.
            # The translucent highlight changes many pixels by only a
            # few levels. Compare just the first two rows in both directions.
            def selection():
                return changed(image(), root, 5).crop((60, 50, 500, 126)).histogram()[255]
            request("press", "down")
            wait_for(lambda: selection() > 2000, proc)
            request("press", "up")
            wait_for(lambda: selection() < 100, proc)
            if navigation:
                command_navigation(proc.pid, navigation, lambda key: request("press", key))
                wait_for(lambda: selection() < 100, proc)
            for token in ("n", "e"):
                request("press", token)
            three = expect(168)
            request("press", "w")
            one = expect(100)
            idle("one")
            request("press", "backspace")
            assert changed(expect(168), three).histogram()[255] < 100
            request("press", "w")
            assert changed(expect(100), one).histogram()[255] < 100
            assert not status()["pinned_session"]
            request("press", "enter")
            expect(62)
            state = status()
            assert uuid.UUID(state["pinned_session"]) and state["visible"] and not state["active"]
            request("press", "esc")
            expect(0)
            idle("dismissed")
            request("text", "/quit")
            request("press", "enter")
            assert proc.wait(timeout=5) == 0
            log(inline_picker="selection, filtering, expansion, confirmation and dismissal")
        finally:
            if proc.poll() is None:
                proc.terminate()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("app", type=Path)
    parser.add_argument("--idle", type=float, default=0, help="measure seconds per visible state")
    parser.add_argument("--navigation", type=int, default=0, help="seconds per navigation rate")
    args = parser.parse_args()
    if not __debug__ or args.idle < 0 or not math.isfinite(args.idle) or args.navigation < 0:
        parser.error("enable assertions and supply non-negative measurement intervals")
    with tempfile.TemporaryDirectory(prefix="cyberhand-inline-") as tmp:
        root = Path(tmp)
        cli = shutil.copy2(args.cli.resolve(strict=True), root / "cyberhand")
        app = shutil.copy2(args.app.resolve(strict=True), root / "cyberhand-harness")
        with desktop(root) as (env, _, split):
            split()
            exercise(cli, app, env, args.idle, args.navigation)


if __name__ == "__main__":
    main()
