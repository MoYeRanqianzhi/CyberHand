"""Make the work in All Hands inspectable outside a video player.

Each zip is separate from the social publishing kit. It carries no program
binaries, profiles or browser sessions. In particular, preserve the ORIGINAL
run response, not an expected result reserialized by the art department.
check_workshop.py replays the *unpacked* shop on a separate port.
"""
from argparse import ArgumentParser
from hashlib import sha256
from io import BytesIO, StringIO
import csv
import json
from pathlib import Path
import re
import shutil
import subprocess
from zipfile import ZipFile, ZIP_DEFLATED, ZIP_STORED

from timeline import (CACHE,HAND,HERE,ROOT,OUT as CURRENT,EDITOR_REV,URL,
                      FPS,choose,read)
from deliver_hands import OUT,compression,video_filter
from event import BRIEF,take,art,sample_skill
from schedule import proof
from office import selected
from shop import catalog
from test_take import CHECK,SOURCE,TEST
from continuity import original

WORK=CACHE/"samples"
DEST=OUT/"Proof"
SHOP=CACHE/(CACHE/"compare.txt").read_text().strip()
FONTS=HAND/"assets/fonts"
CLIP=WORK/"opener.mp4"


def digest(file):
    return sha256(file.read_bytes()).hexdigest()


def photograph():
    """Reuse photographed JPEGs only if they match the original job."""
    manifest=read(SHOP/"source.json")
    assert manifest["layout"] is False
    for name in ["lamp.html","lamps.js","catalog.py"]:
        assert digest(HERE/"shop"/name)==manifest["files"][name],name
    root=WORK/"images"
    root.mkdir(parents=True,exist_ok=True)
    photos={name.lstrip("/"):(root/Path(name).name,h)
            for name,h in manifest["photography"].items()}
    if any(not path.exists() or digest(path)!=h for path,h in photos.values()):
        for name,data in catalog.assets("print",False).items():
            file,h=photos[name.lstrip("/")]
            assert sha256(data).hexdigest()==h
            file.write_bytes(data)
    assert len(photos)==96
    print("96 original photographs",flush=True)
    return {name:p.read_bytes() for name,(p,h) in photos.items()}


def selection(lang,photos):
    # Keep the product detail pages exactly as in the recording. Improve
    # only the unfilmed link directory for a narrow display in the handout.
    home=catalog.index(lang).decode().replace("<title>",
            '<meta name="viewport" content="width=device-width,initial-scale=1"><title>')
    title=choose(lang,"台灯系列  ·  演示目录","Table lamps  ·  Demo catalogue")
    extra=("""
    body{margin:3vw auto;width:min(94%,1580px);grid-template-columns:repeat(auto-fit,minmax(min(165px,42vw),1fr));
       gap:2em 1em;color:#112038;background:#fdfcfb}
    header{grid-column:1/-1;display:flex;justify-content:space-between;align-items:baseline;
       border-bottom:1px solid #ccd1d7;padding-bottom:1em;flex-wrap:wrap}
    header b{font-size:clamp(24px,4vw,42px);letter-spacing:-.045em}
    img{display:block;aspect-ratio:1;object-fit:cover;border-radius:1em;margin-bottom:.6em}
    a:hover{color:#0059ca}
    </style><header><b>Candeo</b><span>"""+title+"</span></header>")
    files={"index.html":home.replace("</style>",extra).encode(),**photos}
    for i in range(96):
        files[f"pages/{i+1:02}.html"]=catalog.page(i,lang)
    for f in ("lamps.js","serve.py"):
        files[f]=(HERE/"shop"/f).read_bytes()
    for f in ("Inter.ttf","OFL-Inter.txt"):
        files[f]=(FONTS/f).read_bytes()
    assert read(SHOP/lang/"lamps.json")["result"]==catalog.expected(lang)
    for name in ("lamps.json","quotes.csv"):
        files["result/"+name]=(SHOP/lang/name).read_bytes()
    return {"shop/"+name:v for name,v in files.items()}


def opener():
    """The same sequence seen on the stage and through the video reader.

    No synthetic speech, stock audio, padding or extra hold frame in this
    2.5 second mute plate. Match the print's SDR conversion and chroma grid.
    """
    recipe=[video_filter(3840),*compression(3840,"fine")]
    files=[take(i) for i in range(150)]
    h=sha256(json.dumps(recipe).encode())
    for file in files:
        h.update(file.read_bytes())
    seen=WORK/"opener.json"
    if (CLIP.is_file() and seen.exists() and
            read(seen)==dict(source=h.hexdigest(),encoded=digest(CLIP))):
        return
    work=WORK/"opening.tmp.mp4"
    subprocess.run(["ffmpeg","-v","error","-nostdin","-xerror","-y","-framerate",str(FPS),
                    "-start_number","0","-i",str(files[0].parent/"%03d.png"),"-an",
                    "-frames:v","150","-vf",*recipe,"-movflags","+faststart+write_colr",
                    str(work)],check=True)
    info=json.loads(subprocess.check_output(["ffprobe","-v","error","-count_frames",
         "-show_streams","-of","json",str(work)]))
    v,=info["streams"]
    assert (v["width"],v["height"],v["avg_frame_rate"],v["nb_read_frames"])==(3840,2160,"60/1","150")
    assert v["color_space"]=="bt709" and float(v["duration"])==2.5
    work.replace(CLIP)
    seen.write_text(json.dumps(dict(source=h.hexdigest(),encoded=digest(CLIP))))
    print("opening film",CLIP.stat().st_size,flush=True)


def show(lang):
    # Same sequenced pixels used for the stage monitors. The browser
    # handout is its own export, so the viewer can actually cue page two.
    L=lambda z,e:choose(lang,z,e)
    labels=dict(lang=lang,launch=L("新品发布会","Product launch"),opener=L("开场片","Opening film"),
                signups=L("报名人数 2,480","2,480 signups"),questions=L("现场提问","Questions"),
                back=L("上一页","Back"),next=L("下一页","Next"),full=L("全屏","Full screen"),
                play=L("播放","Play"),reset=L("回到首页","Restart"))
    ui=(HERE/"show.html").read_text(encoding="utf-8")
    document=re.sub("{{([a-z]+)}}",lambda m:labels[m[1]],ui)
    assert "{{" not in document
    files={"index.html":document.encode(),"opener.mp4":CLIP.read_bytes(),
           "lights.png":take(149).read_bytes(),"launch/SKILL.md":sample_skill(lang).encode(),
           "brief.txt":(BRIEF[lang]["recording"]+"\n").encode()}
    for i in range(4):
        image=art(lang,i).im
        assert image.width*9==image.height*16
        out=BytesIO()
        image.save(out,"PNG",compress_level=5)
        files[f"{i+1:02}.png"]=out.getvalue()
    table=StringIO(newline="")
    w=csv.writer(table)
    w.writerow(L(["时间","新增报名","累计报名"],["Time","New","Total"]))
    previous=0
    for hour,n in enumerate(BRIEF["signups"],6):
        w.writerow([f"{hour:02}:00",n-previous,n])
        previous=n
    assert hour==17 and previous==2480
    files["signups.csv"]=table.getvalue().encode("utf-8-sig")
    files["schedule.json"]=(json.dumps(proof(lang),ensure_ascii=False,indent=2)+"\n").encode()
    # Keep only the finished pair. The JS builder also produces a local
    # validation receipt, slide previews and metadata that must stay private.
    office=selected()/lang
    for name in ("signups.xlsx","launch.pptx"):
        files[name]=(office/name).read_bytes()
    return {"launch/"+k:v for k,v in files.items()}


def rust():
    """Export only the captured command, stdout, hashes and line locations.

    Compiler logs can contain absolute directories. Neither a machine path
    nor the temporary archive or build cache belongs in this handout.
    """
    old=ROOT/".cache/launch"
    result=read(old/(old/"source.txt").read_text().strip()/"take.json")
    assert result["archive"]==EDITOR_REV
    assert result["sha256"]==sha256(original(SOURCE).encode()).hexdigest()
    assert result["source"]==SOURCE and result["command"]==TEST
    assert any(CHECK+" ... ok" in s for s in result["lines"])
    assert any("1 passed; 0 failed" in s for s in result["lines"])
    words=[f"https://{URL}/blob/{EDITOR_REV}/{SOURCE}#L124",
           f"https://{URL}/blob/{EDITOR_REV}/{SOURCE}#L184-L187",
           "SHA-256  "+result["sha256"],"",TEST,"",*result["lines"],""]
    assert not re.search(r"\b[A-Za-z]:[\\/]", "\n".join(words))
    return {"rust/test.txt":"\n".join(words).encode()}


def drawing(lang):
    root=CACHE/"drawing"
    origin=CURRENT/"Proof"/"Koi"/f"Twin-koi-{lang}.html"
    info=read(root/(root/"selected.txt").read_text().strip()/"results.json")
    assert info[lang]["sha256"]==digest(origin)
    target=DEST/"Koi"/origin.name
    target.parent.mkdir(parents=True,exist_ok=True)
    shutil.copyfile(origin,target)
    assert digest(target)==info[lang]["sha256"]
    return {"studio/"+origin.name:target.read_bytes()}


def pack(lang,photos,catalogue_only=False):
    data=selection(lang,photos)
    if catalogue_only:
        dest=WORK/f"shop-{lang}.zip"
    else:
        data.update(show(lang))
        data.update(rust())
        data.update(drawing(lang))
        data["README.md"]=(HERE/f"workshop-{lang}.md").read_bytes()
        dest=DEST/f"All-Hands-{lang}.zip"
    work=WORK/dest.name.replace(".zip",".tmp.zip")
    with ZipFile(work,"w") as package:
        for name,b in sorted(data.items()):
            assert not name.startswith("/") and ".." not in name
            method=ZIP_STORED if Path(name).suffix in (".jpg",".mp4",".png",".xlsx",".pptx") else ZIP_DEFLATED
            package.writestr(name,b,compress_type=method)
    with ZipFile(work) as package:
        assert sorted(data)==sorted(package.namelist())
        for name,b in data.items():assert package.read(name)==b
    work.replace(dest)
    print(dest.name,len(data),"files",dest.stat().st_size,"bytes",flush=True)


if __name__=="__main__":
    p=ArgumentParser(description=__doc__)
    p.add_argument("--shop",action="store_true",help="Exercise only the shop while plates are rendering")
    args=p.parse_args()
    photos=photograph()
    if not args.shop:opener()
    for lang in ["zh","en"]:pack(lang,photos,args.shop)
