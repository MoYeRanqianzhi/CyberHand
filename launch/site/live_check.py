"""Reproduce the exact short form shown on the CLI, including defaults.

The rehearsal has separate screenshot instrumentation and a dynamic port.
Here a loopback fixture listens on the default port, with no controller
other than CyberHand, and the displayed command takes no extra arguments.
The conflicting time is read from the exact mobile JSON on camera.
"""
from http.server import ThreadingHTTPServer
from io import BytesIO
from pathlib import Path
import json
import os
import subprocess
from tempfile import mkdtemp
from threading import Thread

from PIL import Image

from rehearse import SITE, ROOT, CACHE, Local, JS, write

COMMAND="cyberhand run --file "+JS.name


def take_short(cli=None,output=None):
    """Optionally repeat the four takes on a different release binary.

    A separate output directory keeps the movie's actual photographic
    record intact. The second run still compares each result with the
    same raw capture and uses the identical no-options command.
    """
    shoot=CACHE/(CACHE/"site.txt").read_text(encoding="utf-8").strip()
    if cli is None:cli=ROOT/".cache"/"cargo"/"release"/"cyberhand.exe"
    work=Path(mkdtemp(prefix="short-",dir=shoot if output is None else output))
    env=dict(os.environ,CYBERHAND_HOME=str(work/"home"))
    env["PATH"]=str(cli.parent)+os.pathsep+env.get("PATH","")
    with ThreadingHTTPServer(("127.0.0.1",49316),Local) as server:
        server.art={}
        for name,num in [("loop.jpg",337),("detail.jpg",62)]:
            photo=BytesIO()
            with Image.open(CACHE/"optical"/"main"/"eight"/f"{num:04}.png") as im:
                im.convert("RGB").save(photo,"JPEG",quality=97,subsampling=0)
            server.art[name]=photo.getvalue()
        other=Path(os.environ.get("CYBERHAND_HAND",ROOT.parent/"promo-film"))
        server.font=(other/"assets"/"fonts"/"Inter.ttf").read_bytes()
        thread=Thread(target=server.serve_forever,daemon=True)
        thread.start()
        try:
            for lang in ["zh","en"]:
                for state in ["before","after"]:
                    path=shoot/lang/state
                    payload=json.loads((path/"mobile-copy.json").read_text(encoding="utf-8"))
                    server.lang=lang
                    server.mobile=payload["signup"]["time"]
                    # Set executable explicitly on Windows so a separately
                    # installed older binary cannot supersede this build.
                    p=subprocess.run(COMMAND.split(),executable=str(cli),cwd=SITE,
                                     env=env,capture_output=True,encoding="utf-8",timeout=160)
                    if p.returncode:raise ValueError(p.stderr+" "+p.stdout)
                    receipt=json.loads(p.stdout)
                    expected=json.loads((path/"run.json").read_text(encoding="utf-8"))
                    assert receipt["status"]=="ok" and receipt["result"]==expected["result"]
                    name=f"{lang}-{state}.json"
                    (work/name).write_text(p.stdout,encoding="utf-8")
                    print(name,p.stdout.strip(),flush=True)
        finally:
            server.shutdown()
            thread.join()
    if output is None:(shoot/"short.txt").write_text(work.name,encoding="utf-8")
    return work


if __name__=="__main__":
    take_short()
