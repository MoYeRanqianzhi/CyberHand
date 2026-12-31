"""Verify Go's extra header with the packaged CLI and a loopback-only fixture.

The stub has no upstream. It accepts an anonymous test profile and rejects the
first case solely on the header name. Never publish a session ID, sibling
environment variables or a request body from the captured exchange.
"""
from argparse import ArgumentParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from uuid import UUID
import json
import os
import subprocess

BUILD = Path(__file__).resolve().parents[1] / ".build"
KEY = "x-opencode-session"
PATH = "/inference/go/openai/v1"


def isolated(home):
    # Use a blank course user even if the editor also runs CyberHand.
    env = {k: os.environ[k] for k in ("PATH", "PATHEXT", "SystemRoot", "WINDIR",
           "COMSPEC", "SystemDrive", "LANG", "LC_ALL") if k in os.environ}
    return dict(env, CYBERHAND_HOME=str(home), HOME=str(home), USERPROFILE=str(home),
                TEMP=str(home), TMP=str(home), NO_PROXY="127.0.0.1,localhost")


def run(cli):
    seen = []

    class Fixture(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            self.rfile.read(int(self.headers.get("content-length", "0")))
            value = self.headers.get(KEY)
            seen.append((self.path, value))
            status = 200 if value else 400
            if value and len(seen) > 1 and seen[-2][1] == value:
                # Finish the task through the real agent's handoff contract.
                call = {"id": "c0", "type": "function", "function": {"name": "handoff",
                        "arguments": json.dumps({"completed": True, "text": "OK"})}}
                body = {"choices": [{"finish_reason": "tool_calls", "message": {"tool_calls": [call]}}]}
            elif value:
                # One incomplete reply makes CyberHand request a follow-up.
                # This tests header stability across a real task boundary.
                body = {"choices": [{"finish_reason": "stop", "message": {"content": "Checking."}}]}
            else:
                body = {"error": {"message": "missing x-opencode-session (local test)"}}
            data = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    with TemporaryDirectory(dir=BUILD) as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        home = Path(tmp)
        def call(*args):
            return subprocess.run([cli, *args], cwd=home, env=isolated(home), capture_output=True,
                                  timeout=40, encoding="utf-8", errors="replace")
        try:
            print(call("--version").stdout.strip())
            profile = {"api": "openai-completions", "base_url": f"http://127.0.0.1:{server.server_port}{PATH}",
                       "models": [{"id": "fixture", "tools": True, "input": ["text"], "output": ["text"]}]}
            for name in ("missing", "configured", "new task"):
                if name != "missing":
                    profile["session_header"] = KEY
                (home / "models.json").write_text(json.dumps({"providers": {"go": profile}}), encoding="utf-8")
                count = len(seen)
                result = call("agent", "--no-shell", "--model", "go/fixture", "Reply only with OK.")
                if count == len(seen):
                    raise RuntimeError("Did not reach the local test endpoint: " + result.stderr[:400])
                assert all(path == PATH + "/chat/completions" for path, _ in seen[count:])
                if name == "missing":
                    assert result.returncode and seen[-1][1] is None
                    print("LOCAL 400   missing", KEY)
                else:
                    assert not result.returncode and "OK" in result.stdout
                    value = seen[-1][1]
                    assert len(seen) == count + 2 and UUID(value) and all(v == value for _, v in seen[count:])
                    if name == "new task":
                        assert value != seen[count - 1][1]
                    print("LOCAL 200  ", KEY, "contains a task UUID", f"({name})")
        finally:
            server.shutdown()
            worker.join()


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path, help="Path of an installed native CLI executable")
    BUILD.mkdir(exist_ok=True)
    run(parser.parse_args().cli.resolve(strict=True))
