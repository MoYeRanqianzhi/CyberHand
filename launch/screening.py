"""Use the product itself to play, seek and switch the local release.

A private HTTP server with a strict inventory allows browser range seeks in
multi-gigabyte files. No access to any checkout, credentials or external
website is required by the page. Keep the short benchmark trials strictly
separate from final inspection. They check the controls before long renders
are ready but cannot certify the movie or the remaining eleven chapters.
"""
from argparse import ArgumentParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import subprocess
from tempfile import mkdtemp
from threading import Thread

from continuity import ROOT, OUT, CACHE, END, FPS
from deliver import NAMES, STAGE, TEST, path
from package import tracks, viewer, STORY

MIME={".html":"text/html; charset=utf-8",".mp4":"video/mp4",".png":"image/png",
      ".jpg":"image/jpeg",".srt":"text/plain; charset=utf-8",".vtt":"text/vtt"}
SCRIPT=ROOT/"launch/player/check-player.js"


class Media(BaseHTTPRequestHandler):
    def log_message(self,*args):
        pass

    def do_GET(self):
        self.stream(True)

    def do_HEAD(self):
        self.stream(False)

    def stream(self,body):
        # Never map an arbitrary URL onto the filesystem. The player
        # and all of its files are known before the first request.
        file=self.server.allow.get(self.path)
        if file is None:
            self.send_error(404)
            return
        size=file.stat().st_size
        request=self.headers.get("Range")
        left,right=0,size-1
        if request:
            m=re.fullmatch(r"bytes=(\d+)-(\d*)",request)
            if m:
                left=int(m[1])
                right=min(right,int(m[2])) if m[2] else right
            if not m or not 0<=left<=right<size:
                self.send_response(416)
                self.send_header("Content-Range","bytes */"+str(size))
                self.end_headers()
                return
            self.server.positions.add((self.path,left))
        self.send_response(206 if request else 200)
        self.send_header("Content-Type",MIME[file.suffix])
        self.send_header("Content-Length",str(right-left+1))
        self.send_header("Accept-Ranges","bytes")
        if request:self.send_header("Content-Range",f"bytes {left}-{right}/{size}")
        self.end_headers()
        if not body:return
        with file.open("rb") as f:
            f.seek(left)
            try:
                while remaining:=right+1-f.tell():
                    data=f.read(min(remaining,256*1024))
                    if not data:raise IOError(file)
                    self.wfile.write(data)
            except ConnectionError:
                # A seek cancels the old request as soon as the browser
                # has read the relevant frames. It will request a new one.
                pass


def inventory(dest,bench):
    if bench:
        # Both buttons deliberately read the same technical strip here.
        # A temporary HTML page and genuine individual covers exercise
        # all other resources and keep the real export folder untouched.
        import artwork
        tracks(dest)
        viewer(dest)
        art=CACHE/"art"
        artwork.ART=art
        artwork.mark()
    else:
        art=dest/"Artwork"
        assert dest==OUT
    allow={"/index.html":dest/"index.html","/Artwork/pointer.png":art/"pointer.png"}
    if not bench:allow["/Proof/index.html"]=dest/"Proof"/"index.html"
    for lang in ("zh","en"):
        if not bench:
            name=f"Proof/CyberHand-{lang}-details.png"
            allow["/"+name]=dest/name
        for ext in ("srt","vtt"):
            name=f"Captions/CyberHand-{lang}."+ext
            allow["/"+name]=dest/name
        for ext in ("png","jpg"):
            name=f"CyberHand-{lang}-cover."+ext
            allow["/Artwork/"+name]=art/name
        for width in NAMES:
            media=path(lang,width)
            trial=STAGE/f"bench-zh-{width}-print.mp4"
            allow["/"+media.name]=trial if bench else media
    for file in allow.values():
        assert file.is_file() and file.stat().st_size>0,file
    return allow


def screen(cli,bench):
    root=CACHE/"screening"
    root.mkdir(parents=True,exist_ok=True)
    work=Path(mkdtemp(prefix="controls-" if bench else "film-",dir=root))
    print("Screening",work,flush=True)
    with ThreadingHTTPServer(("127.0.0.1",0),Media) as server:
        server.allow=inventory(work if bench else OUT,bench)
        server.positions=set()
        thread=Thread(target=server.serve_forever,daemon=True)
        thread.start()
        args=dict(origin=f"http://127.0.0.1:{server.server_port}",
                  times=[t for t,_,_ in STORY["chapters"]],cues=len(STORY["descriptions"]),
                  duration=len(TEST)/FPS if bench else END)
        try:
            cmd=[str(cli.resolve()),"run","--file",SCRIPT.name,"--args",json.dumps(args),
                 "--browser-session",work.name,"--browser-root",str(work)]
            env=dict(os.environ,CYBERHAND_HOME=str(work/"home"))
            job=subprocess.run(cmd,cwd=SCRIPT.parent,env=env,capture_output=True,
                               encoding="utf-8",timeout=300)
        finally:
            server.shutdown()
            thread.join()
    (work/"report.json").write_text(job.stdout,encoding="utf-8")
    if job.returncode:raise ValueError(job.stderr+" "+job.stdout)
    receipt=json.loads(job.stdout)
    assert receipt["status"]=="ok",receipt
    result=receipt["result"]
    assert [s["width"] for s in result]==[1440,820,390,320]
    visits=list(reversed([i for i,t in enumerate(args["times"]) if t/FPS<args["duration"]]))
    for item in result:
        states=item["states"]
        assert states["visited"]==visits
        assert len(states["results"])==6
        print(item["width"],"px |",len(visits),"seeks | 6 player states",flush=True)
    positions=sorted(server.positions)
    # The small sample may fit the decoder's initial read buffer. For
    # release files, jumping backward from the finale must exercise at
    # least one nonzero offset in each language.
    if not bench:
        for lang in ("zh","en"):
            assert any(start>0 and name.startswith("/CyberHand-"+lang) for name,start in positions)
    (work/"positions.json").write_text(json.dumps(positions,indent=2))
    (root/("bench.txt" if bench else "release.txt")).write_text(work.name,encoding="ascii")


if __name__=="__main__":
    p=ArgumentParser(description=__doc__)
    p.add_argument("--bench",action="store_true")
    p.add_argument("--cli",type=Path,default=ROOT/".cache/cargo/release/cyberhand.exe")
    a=p.parse_args()
    screen(a.cli,a.bench)
