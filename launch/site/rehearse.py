"""Run all four page checks (two edits, two languages) with CyberHand.

The server can return only the three layouts and two local assets. There
are no public addresses, registration forms, accounts or remote fonts.
A run folder is promoted to a production source only after all page times,
screenshots and clocks have been checked. No browser pixels are drawn here.
"""
from argparse import ArgumentParser
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
import json
import os
from pathlib import Path
import re
import subprocess
from tempfile import mkdtemp
from threading import Thread

from PIL import Image

SITE=Path(__file__).resolve().parent
ROOT=SITE.parents[1]
CACHE=ROOT/".cache"/"launch"
JS=SITE/"check-launch.js"
PAGES=["agenda","confirmation","signup"]
SIZES={1920:1080,1366:768,820:1180,390:844}
WORDS={
    "zh": dict(series="周五直播", event="新品发布会", hello="周五", friday="见。",
               day="周五晚", rsvp="预约直播", online="线上直播", agenda="活动日程",
               ticket="入场券", intro="开场影片", demo="产品演示", qa="现场问答",
               saved="预约成功。", access="线上入场券", correct="20:00", old="19:00"),
    "en": dict(series="Friday Live", event="Product launch", hello="See you ", friday="Friday.",
               day="Friday", rsvp="Save my seat", online="Live online", agenda="Schedule",
               ticket="My ticket", intro="Opening film", demo="Live demo", qa="Audience Q&A",
               saved="You’re in.", access="Online admission", correct="8 PM", old="7 PM")
}
ARROW='<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12H20 M13 5L20 12L13 19"/></svg>'


def template(route, lang, mobile):
    words=WORDS[lang]
    page=dict(agenda=words["agenda"],confirmation=words["ticket"],signup=words["event"])
    values=dict(words,route=route,language=lang,mobile=mobile,page=page[route],arrow=ARROW,
                minutes="分钟" if lang=="zh" else "min")
    html=(SITE/"event.html").read_text(encoding="utf-8")
    return re.sub(r"{{([a-z]+)}}",lambda m:values[m[1]],html).encode("utf-8")


class Local(BaseHTTPRequestHandler):
    def do_GET(self):
        path=self.path[1:]
        if path in ("loop.jpg","detail.jpg"):
            buf,mime=self.server.art[path],"image/jpeg"
        elif path=="display.ttf":
            buf,mime=self.server.font,"font/ttf"
        elif path in PAGES:
            buf=template(path,self.server.lang,self.server.mobile)
            mime="text/html; charset=utf-8"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type",mime)
        self.send_header("Content-Length",str(len(buf)))
        self.end_headers()
        self.wfile.write(buf)

    def do_POST(self):
        # The client returns only public geometry for centering the film
        # camera. Reject invalid bounds before accepting this sidecar.
        count=int(self.headers.get("Content-Length","0"))
        if self.path!="/bounds" or not 0<count<=1024:
            self.send_error(400)
            return
        info=json.loads(self.rfile.read(count))
        if info["width"] not in SIZES or info["path"] not in PAGES:
            self.send_error(400)
            return
        self.server.boxes[info["path"]+"-"+str(info["width"])]=info["positions"]
        self.send_response(204)
        self.end_headers()

    def log_message(self,*_):
        pass


def write(dest,value):
    dest.write_text(json.dumps(value,ensure_ascii=False,indent=2)+"\n",encoding="utf-8")


def shoot(cli, folder, server, lang, before):
    folder.mkdir(parents=True)
    edit="before" if before else "after"
    words=WORDS[lang]
    server.lang=lang
    server.boxes={}
    # This file is also what the developer sees in the mobile copy shot.
    # JSON contains the exact one field changed in each take.
    copy=folder/"mobile-copy.json"
    write(copy,{"signup":{"time":words["old" if before else "correct"]}})
    server.mobile=json.loads(copy.read_text(encoding="utf-8"))["signup"]["time"]
    args=dict(origin=f"http://127.0.0.1:{server.server_port}",stills=True)
    env=dict(os.environ,CYBERHAND_HOME=str(folder.parents[1]/"home"))
    cmd=[cli,"run","--file",JS.name,"--args",json.dumps(args),"--browser-session",
         f"{folder.parents[1].name}-{lang}-{edit}","--browser-root",str(folder)]
    proc=subprocess.run(cmd,cwd=SITE,capture_output=True,encoding="utf-8",env=env,timeout=240)
    (folder/"run.json").write_text(proc.stdout,encoding="utf-8")
    if proc.returncode:
        raise RuntimeError(proc.stderr+" "+proc.stdout)
    receipt=json.loads(proc.stdout)
    issues=[dict(route="signup",width=390,found=[words["old"]],expected=words["correct"])]
    expected=dict(checked=12,passed=11 if before else 12,issues=issues if before else [])
    if receipt["status"]!="ok" or receipt["result"]!=expected:
        raise ValueError(receipt)
    write(folder/"bounds.json",server.boxes)
    for page in PAGES:
        for w,h in SIZES.items():
            key=page+"-"+str(w)
            [(x,y,tw,th)]=server.boxes[key]
            assert x>=0 and y>=0 and x+tw<=w and y+th<=h, (key,x,y,tw,th)
            with Image.open(folder/(key+".png")) as img:
                d=5 if w<500 else 2
                assert img.size==(w*d,h*d),(key,img.size)
                img.verify()
    print(lang,edit,receipt,flush=True)
    return receipt


def main():
    parser=ArgumentParser()
    parser.add_argument("--cli",type=Path,default=ROOT/".cache"/"cargo"/"release"/"cyberhand.exe")
    parser.add_argument("--negative",type=Path,default=CACHE/"optical"/"main"/"eight"/"0337.png")
    args=parser.parse_args()
    cli=str(args.cli.resolve())
    take=Path(mkdtemp(prefix="site-",dir=CACHE))
    version=subprocess.check_output([cli,"--version"],encoding="utf-8").strip()
    detail=args.negative.with_name("0062.png")
    digest=lambda: {file.name:sha256(file.read_bytes()).hexdigest() for file in
                    [JS,SITE/"event.html",args.negative,detail]}
    proof=dict(version=version,sources=digest())
    print(version,take,flush=True)
    with ThreadingHTTPServer(("127.0.0.1",0),Local) as server:
        server.art={}
        for name,image in [("loop.jpg",args.negative),("detail.jpg",detail)]:
            photo=BytesIO()
            with Image.open(image) as im:
                im.convert("RGB").save(photo,"JPEG",quality=97,subsampling=0)
            server.art[name]=photo.getvalue()
        other=Path(os.environ.get("CYBERHAND_HAND",ROOT.parent/"promo-film"))
        server.font=(other/"assets"/"fonts"/"Inter.ttf").read_bytes()
        thread=Thread(target=server.serve_forever,daemon=True)
        thread.start()
        try:
            for lang in ["zh","en"]:
                for edit in ["before","after"]:
                    proof[lang+"-"+edit]=shoot(cli,take/lang/edit,server,lang,edit=="before")
        finally:
            server.shutdown()
            thread.join()
    assert proof["sources"]==digest()
    write(take/"proof.json",proof)
    (CACHE/"site.txt").write_text(take.name,encoding="utf-8")


if __name__=="__main__":
    main()
