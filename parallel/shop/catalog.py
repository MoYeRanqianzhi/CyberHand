"""Build a private bilingual lighting shop and prove the comparison story.

No actual sales or claims about real suppliers. The two runs read displayed
listing data from a loopback-only website. A separate calculation from the
source stock table checks identifiers, eligibility and delivered totals.
Every view on film comes from CyberHand's own browser path.
"""
from argparse import ArgumentParser
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
import csv
import json
import os
from pathlib import Path
import random
import re
import subprocess
import sys
from tempfile import mkdtemp
from threading import Thread

from PIL import Image

SITE = Path(__file__).resolve().parent
sys.path.insert(0,str(SITE.parent))
from timeline import ROOT, HAND, CACHE, read


MODELS = {
    "zh":["云朵","薄暮","流光","褶影","月环","旋木","层云","垂枝","山岚","双星","露珠","风铃"],
    "en":["Cloud","Dusk","Glint","Pleat","Halo","Spiral","Tier","Branch","Mist","Twins","Dew","Chime"]
}
COLORS = ["blue","red","orange","green","pink","purple","lime","white"]
DYES = ["215ef2","e43723","ffb019","107f76","f77e9d","8050c6","c5dc38","ededed"]
PAINT = {
    "zh":["钴蓝","丹红","琥珀","松绿","樱粉","堇紫","青柠","雾白"],
    "en":["Cobalt blue","Vermilion","Amber","Pine","Blossom","Violet","Lime","Chalk"]
}
DAYS = {
    "zh":["周一","周二","周三","周四","周五","周六"],
    "en":["Monday","Tuesday","Wednesday","Thursday","Friday","Saturday"]
}
WORDS = {
    "zh":dict(shop="全部",lamps="灯具",studio="工作室",category="室内照明　/　台灯",
              each="单价",finish="颜色",available="现货",units="盏",date="预计到货",
              freight="每单运费",save="加入对比",added="已加入对比",series="台灯系列",study="演示目录"),
    "en":dict(shop="All",lamps="Lighting",studio="Studio",category="Lighting   /   Table lamps",
              each="Per lamp",finish="Finish",available="In stock",units="units",date="Delivery",
              freight="Flat shipping",save="Compare",added="Added to comparison",
              series="Table lamps",study="Demo catalogue")
}
# Twelve suppliers offer the chosen color. Six carry enough units. Of
# those, only three can meet the deadline. The lowest ticket price loses
# after shipping, so the viewer can see *why* the ordered shortlist matters.
BLUE = [(60,2,158,120),(22,1,168,70),(12,3,129,85),(58,3,149,780),
        (44,3,171,60),(24,5,176,80),(70,5,122,64),(9,4,164,70),
        (16,2,139,214),(45,4,168,223),(8,5,164,84),(81,6,137,72)]


def listing(i,lang):
    style,tone=divmod(i,8)
    stock,day,unit,shipping=BLUE[style]
    if tone:
        # Alternate finishes have their own stock and freight terms.
        stock,day=(stock+19*tone)%117+5,(day+tone)%6+1
        unit,shipping=unit+tone*4,50+(shipping+tone*2)%196
    return dict(sku=f"{i+1:02}",name=MODELS[lang][style],color=COLORS[tone],
                stock=stock,day=day,unit=unit,shipping=shipping)


def page(i,lang):
    row=listing(i,lang)
    dots="".join(f'<a href="/lamp/{8*(i//8)+j+1:02}" aria-label="{PAINT[lang][j]}" '+
                 f'class="dot{" active" if i%8==j else ""}" style="background:#{hex_color}"></a>'
                 for j,hex_color in enumerate(DYES))
    values=dict(WORDS[lang],lang=lang,model=row["name"],id=row["sku"],
                when=DAYS[lang][row["day"]-1],day=str(row["day"]),unit=str(row["unit"]),
                code=row["color"],color=PAINT[lang][i%8],stock=str(row["stock"]),
                shipping=str(row["shipping"]),dots=dots)
    template=(SITE/"lamp.html").read_text(encoding="utf-8")
    return re.sub("{{([a-z]+)}}",lambda m:values[m[1]],template).encode("utf-8")


def index(lang):
    order=list(range(96))
    random.Random(50436).shuffle(order)
    header=(f'<!doctype html><html lang="{lang}"><meta charset="utf-8">'
            '<title>Candeo</title><style>body{display:grid;grid-template-columns:repeat(8,1fr);'
            'font:16px system-ui;gap:1em}a{color:#18223a;text-decoration:none}img{width:100%}</style>')
    return (header+"".join(f'<a data-item href="/lamp/{i+1:02}"><img loading="lazy" '
            f'src="/img/{i+1:02}.jpg">{MODELS[lang][i//8]} · {PAINT[lang][i%8]}</a>'
            for i in order)+"</html>").encode("utf-8")


def assets(tag,layout):
    """Drafts may reuse a lighting test only inside the separate layout run."""
    images={}
    for i in range(96):
        path=CACHE/"lamps"/tag/f"{i:02}.png"
        if layout and not path.is_file():
            path=CACHE/"lamps"/"tests"/f"{[0,10,20,24,37,43,49,62,67,72,84,88][i//8]:02}.png"
        with Image.open(path) as pic:
            if not layout:
                assert pic.width==pic.height and pic.width>=(2450 if i%8==0 else 1600)
            pic.thumbnail((2400,2400) if i%8==0 else (1200,1200))
            b=BytesIO()
            pic.convert("RGB").save(b,"JPEG",quality=97,subsampling=0)
            images[f"/img/{i+1:02}.jpg"]=b.getvalue()
    return images


class Local(BaseHTTPRequestHandler):
    def do_GET(self):
        url=self.path
        mime="text/html; charset=utf-8"
        if url=="/":
            data=index(self.server.lang)
        elif re.fullmatch(r"/lamp/(0[1-9]|[1-8][0-9]|9[0-6])",url):
            data=page(int(url[-2:])-1,self.server.lang)
        elif url in self.server.images:
            mime,data="image/jpeg",self.server.images[url]
        elif url=="/face.ttf":
            mime,data="font/ttf",self.server.face
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type",mime)
        self.send_header("Content-Length",str(len(data)))
        if mime!="text/html; charset=utf-8":
            self.send_header("Cache-Control","public, max-age=3600")
        self.end_headers()
        self.wfile.write(data)

    def log_message(self,*_):
        pass


def expected(lang):
    rows=[listing(i,lang) for i in range(96)]
    blue=[r for r in rows if r["color"]=="blue"]
    enough=[r for r in blue if r["stock"]>=40]
    valid=[dict(r,total=r["unit"]*40+r["shipping"]) for r in enough if r["day"]<=3]
    valid.sort(key=lambda r:r["total"])
    assert [r["total"] for r in valid]==[6440,6740,6900]
    return dict(checked=96,blue=len(blue),available=len(enough),count=40,quotes=valid)


def compare(folder,lang,receipt):
    assert receipt==expected(lang),receipt
    for i in range(1,97):
        with Image.open(folder/f"{i:02}.png") as page:
            assert page.size==(1280,820)
            page.verify()
    # Keep the CSV faithful to the command result. The small host just
    # serializes this JSON, it never changes prices or ranking for the film.
    with (folder/"quotes.csv").open("w",encoding="utf-8-sig",newline="") as f:
        w=csv.writer(f)
        w.writerow(["型号","名称","数量","单价","运费","含运费总价","到货"] if lang=="zh" else
                   ["SKU","Model","Qty","Unit","Shipping","Total (CNY)","Delivery"])
        for r in receipt["quotes"]:
            w.writerow([r["sku"],r["name"],receipt["count"],r["unit"],r["shipping"],
                        r["total"],DAYS[lang][r["day"]-1]])


def mobile(folder,lang,result):
    for r,b in zip(expected(lang)["quotes"],result,strict=True):
        assert b["sku"]==r["sku"] and b["model"]["text"]==r["name"]
        assert b["day"]["text"]==DAYS[lang][r["day"]-1]
        assert b["dimensions"]==[390,844,7] and b["document"][0]==390
        assert b["save"]["y"]+b["save"]["height"]<=844,b
        for state in ["mobile","saved"]:
            with Image.open(folder/(r["sku"]+"-"+state+".png")) as page:
                assert page.size==(2730,5908)
                page.verify()


def run(cli,folder,server,script,opts):
    args=dict(opts,origin=f"http://127.0.0.1:{server.server_port}")
    cmd=[str(cli),"run","--file",script+".js","--args",json.dumps(args),
         "--browser-session",folder.parent.name+"-"+folder.name+"-"+script,
         "--browser-root",str(folder)]
    proc=subprocess.run(cmd,cwd=SITE,capture_output=True,encoding="utf-8",timeout=540,
                        env=dict(os.environ,CYBERHAND_HOME=str(folder.parent/"home")))
    (folder/(script+".json")).write_text(proc.stdout,encoding="utf-8")
    if proc.returncode:
        raise RuntimeError(proc.stderr+proc.stdout)
    receipt=json.loads(proc.stdout)
    assert receipt["status"]=="ok",receipt
    return receipt["result"]


def shoot(options):
    layout=options.layout
    cli=options.cli.resolve()
    folder=Path(mkdtemp(dir=CACHE,prefix="layout-" if layout else "compare-"))
    version=subprocess.check_output([str(cli),"--version"],encoding="utf-8").strip()
    print(version,folder,flush=True)
    with ThreadingHTTPServer(("127.0.0.1",0),Local) as server:
        server.face=(HAND/"assets/fonts/Inter.ttf").read_bytes()
        server.images=assets("print",layout)
        info={"cli":version,"layout":layout,"files":{
            f.name:sha256(f.read_bytes()).hexdigest() for f in SITE.iterdir() if f.is_file()},
            "photography":{k:sha256(v).hexdigest() for k,v in server.images.items()}}
        (folder/"source.json").write_text(json.dumps(info,indent=2))
        Thread(target=server.serve_forever,daemon=True).start()
        try:
            for lang in ("zh","en"):
                server.lang=lang
                dest=folder/lang
                dest.mkdir()
                result=expected(lang) if layout else run(cli,dest,server,"lamps",dict(stills=True))
                if not layout:
                    compare(dest,lang,result)
                    print(lang,result,flush=True)
                codes=[r["sku"] for r in result["quotes"]]
                portraits=run(cli,dest,server,"portraits",dict(codes=codes))
                mobile(dest,lang,portraits)
                print(lang,"all mobile controls in view",flush=True)
        finally:
            server.shutdown()
    (CACHE/("layout.txt" if layout else "compare.txt")).write_text(folder.name)


if __name__=="__main__":
    parser=ArgumentParser()
    parser.add_argument("--cli",type=Path,default=ROOT/".cache/cli-audit/release/cyberhand.exe")
    parser.add_argument("--layout",action="store_true")
    shoot(parser.parse_args())
