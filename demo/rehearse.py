"""Rehearse the two run shots without an account, model or public website.

The loopback server serves only three pages and one still. It cannot browse
the checkout or receive registrations. CyberHand owns all browser operations
including optional PNG captures. The host only compares the JSON receipts.
"""
from argparse import ArgumentParser
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
import json
import os
from pathlib import Path
import subprocess
from tempfile import mkdtemp
from threading import Thread
from urllib.parse import urlsplit

from PIL import Image

HERE = Path(__file__).resolve().parent
CACHE = HERE.parent / ".cache"
PAGES = {"agenda": "活动日程", "signup": "预约直播", "confirmation": "预约成功"}
SIZES = {1920: 1080, 1366: 768, 820: 1180, 390: 844}


def poster():
    """A blank background keeps the checker usable before film preparation."""
    data = BytesIO()
    path = CACHE / "sail.png"
    if path.exists():
        with Image.open(path) as image:
            image.convert("RGB").resize((1920, 1080), Image.Resampling.LANCZOS).save(
                data, "JPEG", quality=96, subsampling=0)
    else:
        Image.new("RGB", (1, 1), "#155962").save(data, "JPEG")
    return data.getvalue()


class Rehearsal(BaseHTTPRequestHandler):
    def do_GET(self):
        route = urlsplit(self.path).path[1:]
        if route == "sail.jpg":
            body, media = self.server.art, "image/jpeg"
        elif route in PAGES:
            # Only this value changes between takes. CSS alone determines
            # which of the two labels the browser actually displays.
            body = self.server.html.replace("{{TITLE}}", PAGES[route]).replace(
                "{{ROUTE}}", route).replace("{{MOBILE}}", self.server.mobile).encode("utf-8")
            media = "text/html; charset=utf-8"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", media)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def perform(binary, directory, origin, capture, before):
    directory.mkdir()
    cmd = [binary, "run", "--file", "check-launch.js", "--args",
           json.dumps({"origin": origin, "stills": capture}),
           "--browser-session", "launch-" + directory.parent.name + "-" + directory.name]
    if capture:
        cmd += ["--browser-root", str(directory)]
    # Isolate both takes from ordinary desktop sessions and configuration.
    env = {**os.environ, "CYBERHAND_HOME": str(directory.parent / "home")}
    receipt = subprocess.run(cmd, cwd=HERE, env=env, capture_output=True,
                             encoding="utf-8", timeout=150)
    (directory / "receipt.json").write_text(receipt.stdout, encoding="utf-8")
    if receipt.returncode:
        raise RuntimeError(receipt.stderr + receipt.stdout)
    record = json.loads(receipt.stdout)
    issues = [{"route": "signup", "width": 390, "found": ["19:00"], "expected": "20:00"}]
    expected = {"checked": 12, "passed": 11 if before else 12, "issues": issues if before else []}
    if record["status"] != "ok" or record.get("result") != expected:
        raise ValueError(record)
    if capture:
        for route in PAGES:
            for width, height in SIZES.items():
                with Image.open(directory / f"{route}-{width}.png") as image:
                    if image.size != (width, height):
                        raise ValueError((image.filename, image.size))
                    image.verify()
    print(directory.name, record["result"], flush=True)
    return record["result"]


def main():
    parser = ArgumentParser()
    parser.add_argument("--cli", default="cyberhand")
    parser.add_argument("--stills", action="store_true")
    args = parser.parse_args()
    binary = str(Path(args.cli).resolve()) if Path(args.cli).is_file() else args.cli
    version = subprocess.check_output([binary, "--version"], encoding="utf-8").strip()
    CACHE.mkdir(exist_ok=True)
    take = Path(mkdtemp(prefix="run-", dir=CACHE))
    print(version, take, flush=True)
    script = sha256((HERE / "check-launch.js").read_bytes()).hexdigest()
    proof = {"cli": version, "script_sha256": script}
    with ThreadingHTTPServer(("127.0.0.1", 0), Rehearsal) as server:
        server.art = poster()
        server.html = (HERE / "launch.html").read_text(encoding="utf-8")
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        origin = "http://127.0.0.1:" + str(server.server_port)
        try:
            for tag, label in [("before", "19:00"), ("after", "20:00")]:
                server.mobile = label
                proof[tag] = perform(binary, take / tag, origin, args.stills, tag == "before")
        finally:
            server.shutdown()
            thread.join()
    if sha256((HERE / "check-launch.js").read_bytes()).hexdigest() != script:
        raise ValueError("The script changed between takes")
    (take / "proof.json").write_text(json.dumps(proof, indent=2) + "\n", encoding="utf-8")
    if args.stills:
        # Publish only after both receipts and all PNGs have been checked.
        (CACHE / "last-run.txt").write_text(take.name, encoding="utf-8")


if __name__ == "__main__":
    main()
