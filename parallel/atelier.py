"""Build and exercise the working, offline vector workbook in the film.

This is the same brush program as the cinema renderer, translated only
for the ES shader version and the browser's bottom-up framebuffer. There
is no prerendered picture on the working canvas. CyberHand opens the page,
drags the replay time through multiple states, checks the layer controls
and photographs the live frame that surrounds the printed film insert.
"""
import argparse
import base64
import gzip
from hashlib import sha256
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from functools import partial
from io import BytesIO
import json
import os
import re
from pathlib import Path
from tempfile import mkdtemp
from threading import Thread
import subprocess

from PIL import Image, ImageChops
import numpy as np

from timeline import ROOT, HERE, CACHE, OUT
from pigment import glsl
from koi import work

DEST=OUT/"Proof"/"Koi"
DRAW=CACHE/"drawing"
LAYER=[("pond","水草","Pond",(.11,.77)),("red","朱鲤","Red",(.50,.27)),
       ("blue","青鲤","Blue",(.532,.735)),("ring","涟漪","Wake",(.68,.53))]
DYE=[("墨","Ink","172639"),("朱砂","Vermilion","de3216"),("橘黄","Tangerine","f98228"),
     ("金箔","Gold","ecb044"),("青瓷","Celadon","99c9b1"),("碧绿","Jade","007568"),
     ("石青","Azurite","006899"),("靛蓝","Indigo","173958"),("白垩","Chalk","fcf5df")]


def encode(raw):
    return base64.b64encode(raw).decode("ascii")


def es(shader):
    s=shader.replace("#version 430 core","#version 430")
    s=s.replace("#version 430","#version 300 es\nprecision highp float;\nprecision highp int;")
    # Keep UVs top-down. Only the final clip coordinate changes sign.
    return re.sub(r"(gl_Position=.*?;)",r"\1 gl_Position.y*=-1.;",s)


def build():
    DEST.mkdir(parents=True,exist_ok=True)
    DRAW.mkdir(parents=True,exist_ok=True)
    sheet=work()
    count,points=sheet.export()
    vertices=sheet.vertices()
    print("packing",len(vertices),"vertices from",count,"strokes",points,"points",flush=True)
    counts=np.cumsum([len(m.xy)*2+2 for m in sheet.marks])
    bands=[(k,int(counts[end-1])) for k,end in sheet.bands]
    assert bands[-1][1]==len(vertices)
    group=es((ROOT/"film/gl/full.vert").read_text(encoding="utf-8"))
    grain=np.random.default_rng(32536).integers(0,256,(1024,1024),np.uint8)
    # Store big binary records as a single, non-executable compressed string.
    # Portable file:// delivery must work with the network disconnected.
    first=sorted(m.times[0] for m in sheet.marks)
    cfg=dict(bands=bands,counts=np.searchsorted(first,np.arange(650),"right").tolist(),
             bytes=encode(gzip.compress(vertices.tobytes(),compresslevel=3,mtime=0)),
             noise=encode(gzip.compress(grain,compresslevel=2,mtime=0)),quad=group,
             base=es(glsl("washi.frag")),vert=es(glsl("pigment.vert")),frag=es(glsl("pigment.frag")))
    template=(HERE/"atelier.html").read_text(encoding="utf-8")
    with Image.open(DRAW/"649.png") as print_:
        w,h=print_.size
        for lang in ["zh","en"]:
            L=lambda z,e:z if lang=="zh" else e
            icons=[]
            for key,zh,en,(x,y) in reversed(LAYER):
                small=print_.crop((w*x-w*.111,h*y-h*.139,w*x+w*.111,h*y+h*.139))
                stream=BytesIO()
                small.resize((272,186),Image.Resampling.LANCZOS).save(stream,"WEBP",quality=91)
                icons.append(f'<button id="{key}" aria-pressed="true"><img alt="" '
                             f'src="data:image/webp;base64,{encode(stream.getvalue())}">{L(zh,en)}</button>')
            dots="".join(f'<button aria-label="{L(z,e)}" title="{L(z,e)}" data-hex="#{dye}" '
                         f'style="--ink:#{dye}" aria-pressed="false"></button>' for z,e,dye in DYE)
            cfg.update(play=L("回放","Replay"),pause=L("暂停","Pause"))
            params=dict(name=L("双鲤","Twin koi"),brand=L("画室","Studio"),lang=lang,
                        reset=L("复原","Reset"),play=cfg["play"],save=L("保存图像","Save PNG"),
                        layers=L("图层","Layers"),palette=L("取色","Colors"),
                        time=L("绘制进度","Stroke time"),full=L("全屏","Full screen"),
                        dots=dots,stack="".join(icons),loading=L("正在展开画纸…","Preparing paper…"),
                        config=json.dumps(cfg,ensure_ascii=False,separators=(",",":")))
            page=re.sub(r"{{([a-z]+)}}",lambda m:params[m[1]],template)
            file=DEST/f"Twin-koi-{lang}.html"
            file.write_text(page,encoding="utf-8",newline="\n")
            print(file.name,file.stat().st_size,flush=True)


class Local(SimpleHTTPRequestHandler):
    def do_GET(self):
        if self.path in ["/Twin-koi-zh.html","/Twin-koi-en.html"]:
            return super().do_GET()
        self.send_error(404)

    def log_message(self,*args):
        pass


def film(cli):
    folder=Path(mkdtemp(prefix="desk-",dir=DRAW))
    print(folder,flush=True)
    with ThreadingHTTPServer(("127.0.0.1",0),partial(Local,directory=str(DEST))) as server:
        Thread(target=server.serve_forever,daemon=True).start()
        try:
            args=json.dumps(dict(origin=f"http://127.0.0.1:{server.server_port}"))
            cmd=[str(cli.resolve()),"run","--file","check-atelier.js","--args",args,
                 "--browser-session",folder.name,"--browser-root",str(folder)]
            proc=subprocess.run(cmd,cwd=HERE,capture_output=True,encoding="utf-8",timeout=240,
                                env=dict(os.environ,CYBERHAND_HOME=str(folder/"home")))
            (folder/"run.json").write_text(proc.stdout,encoding="utf-8")
            if proc.returncode: raise RuntimeError(proc.stderr+proc.stdout)
            state=json.loads(proc.stdout)
            assert state["status"]=="ok",state
            print(state["result"],flush=True)
        finally:
            server.shutdown()
    records={}
    for lang in ["zh","en"]:
        page=DEST/f"Twin-koi-{lang}.html"
        for state in ("full","desk"):
            complete=Image.new("RGB",(4416,2484))
            for y in range(0,1242,207):
                with Image.open(folder/f"{lang}-{state}-{y}.png") as segment:
                    assert segment.size==(4416,414)
                    complete.paste(segment,(0,y*2))
            complete.save(folder/(lang+"-"+state+".png"),compress_level=1)
        with (Image.open(folder/(lang+"-full.png")) as image,
              Image.open(DRAW/"649.png") as reference):
            assert image.size==(4416,2484)
            printed=image.convert("RGB").crop((288,162,4128,2322))
            small=printed.resize((960,540),Image.Resampling.LANCZOS)
            other=reference.resize((960,540),Image.Resampling.LANCZOS)
            diff=np.abs(np.asarray(small,dtype=np.int16)-np.asarray(other))
            records[lang]=dict(sha256=sha256(page.read_bytes()).hexdigest(),
                               mean=float(diff.mean()),p99=float(np.percentile(diff,99)))
            print(lang,records[lang],flush=True)
            assert diff.mean()<3.1 and np.percentile(diff,99)<20
        with Image.open(folder/(lang+"-desk.png")) as raw:
            assert raw.size==(4416,2484)
            raw.convert("RGB").save(DRAW/(lang+"-desk.png"),compress_level=2)
        for n in range(178,277):
            with Image.open(folder/f"{lang}-{n}.png") as strip:
                assert strip.size==(4416,162)
                strip.verify()
    (folder/"results.json").write_text(json.dumps(records,indent=2))
    (DRAW/"selected.txt").write_text(folder.name)


if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("--cli",type=Path,default=ROOT/".cache/cli-audit/release/cyberhand.exe")
    p.add_argument("--only-test",action="store_true")
    args=p.parse_args()
    if not args.only_test:build()
    film(args.cli)
