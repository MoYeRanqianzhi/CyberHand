"""Use CyberHand's own browser runner to audit the portable director's page."""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import mimetypes
import os
from pathlib import Path
import subprocess
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT/".cache"


def run(cli, portable):
    # Limit the temporary loopback server to explicit review assets. No
    # Git data, development files or other paths can be opened through it.
    files = [ROOT/"review.html", *(ROOT/"docs"/"frames").glob("*.webp")]
    if not portable:
        files.extend((ROOT/"release"/"Studies").glob("*.png"))
    allowed = {"/"+path.relative_to(ROOT).as_posix():path for path in files}

    class Viewer(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            path = allowed.get(self.path)
            if path is None:
                return self.send_error(404)
            payload = path.read_bytes()
            self.send_response(200)
            media = mimetypes.guess_type(path)[0] or "application/octet-stream"
            self.send_header("Content-Type",media)
            self.send_header("Content-Length",str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    CACHE.mkdir(exist_ok=True)
    folder = Path(tempfile.mkdtemp(dir=CACHE, prefix="review-"))
    print(folder, flush=True)
    with ThreadingHTTPServer(("127.0.0.1",0), Viewer) as srv:
        worker=threading.Thread(target=srv.serve_forever,daemon=True)
        worker.start()
        try:
            url="http://127.0.0.1:"+str(srv.server_port)+"/review.html"
            call = [cli,"run","--file","study/check-review.js","--args",json.dumps({"url":url}),
                    "--browser-root",str(folder),"--browser-session",folder.name]
            reply=subprocess.run(call,cwd=ROOT,capture_output=True,encoding="utf-8",timeout=110,
                                 env=dict(os.environ,CYBERHAND_HOME=str(folder/"home")))
            (folder/"receipt.json").write_text(reply.stdout,encoding="utf-8")
            if reply.returncode:
                raise RuntimeError(reply.stderr+"\n"+reply.stdout)
            data=json.loads(reply.stdout)["result"]
            assert len(data["tests"])==10 and data["history"]==8
            assert len(data["sizes"])==5
            assert all(s["width"]==s["scroll"] and not s["outside"] for s in data["sizes"]), data
            expected=[1920,1080] if portable else [3840,2160]
            assert len(data["zoom"])==6 and all(z[:2]==expected for z in data["zoom"]), data
            print("Passed", data["tests"], expected, [s["width"] for s in data["sizes"]])
            (CACHE/("portable-test.txt" if portable else "local-test.txt")).write_text(folder.name)
        finally:
            srv.shutdown()
            worker.join()


if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("--cli",default="cyberhand")
    p.add_argument("--portable",action="store_true")
    options=p.parse_args()
    run(options.cli,options.portable)
