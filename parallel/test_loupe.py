"""Compare the 1:1 viewer with its PNGs, including on a high-DPI phone.

CyberHand reads the local page and supplies the screenshots. The browser
test checks both sources in every canvas. A second, independent test checks
a rectangle of the browser screenshot itself, after CSS layout, scaling and
compositing. An incorrect device pixel ratio or a half-pixel blur cannot be
detected by comparing two PNG file headers.
"""
from argparse import ArgumentParser
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
from tempfile import mkdtemp
from threading import Thread

import cv2
import numpy as np

from inspect_crops import ORDER
from timeline import ROOT,CACHE,HERE,read
from deliver_hands import TEST,OUT
from details import PROOF,CUTS
from screening import Media

SCRIPT=HERE/"tests"/"check-loupe.js"


def test_area(work,folder,item):
    width=item["width"]
    actual=cv2.imread(str(work/f"actual-{width}.png"))
    crop=cv2.imread(str(folder/item["lang"]/(item["name"]+".png")))
    area=item["area"]
    d=area["dpr"]
    # Browser captures may omit the vertical scrollbar. Test the physical
    # width of the page, which encloses the centred loupe, rather than the
    # requested viewport including its gutter.
    assert abs(d-item["scale"])<.001
    assert abs(actual.shape[1]-(area["width"]+2*area["left"])*d)<=1
    # The centre of a product card can be blank. Test the entire visible
    # interior (including shipping, the pointer and the button) leaving
    # the CSS border radius outside the comparison. The template locates
    # the pan offset only. The actual acceptance test is per-channel
    # equality over the full, unfiltered device-pixel patch.
    margin=int(np.ceil(18*d))
    x=round(area["left"]*d)+margin
    y=round(area["top"]*d)+margin
    width_px,height_px=area["backing"]
    patch=actual[y:y+height_px-2*margin,x:x+width_px-2*margin]
    h,w=patch.shape[:2]
    assert h==height_px-2*margin and w==width_px-2*margin
    assert 140<=h<=crop.shape[0] and 180<=w<=crop.shape[1]
    score=cv2.matchTemplate(crop,patch,cv2.TM_SQDIFF)
    u,v=cv2.minMaxLoc(score)[2]
    expected=crop[v:v+h,u:u+w]
    error=cv2.absdiff(expected,patch)
    print(width,"px",d,"dppx",u,v,"std",round(patch.std(),2),"max",error.max(),
          "mean",round(error.mean(),4),flush=True)
    return dict(width=width,x=int(u),y=int(v),pixels=w*h,max=int(error.max()),std=round(float(patch.std()),2))


def check(cli,bench):
    base=CACHE/"screening"
    base.mkdir(exist_ok=True,parents=True)
    work=Path(mkdtemp(prefix="loupe-bench-" if bench else "loupe-",dir=base))
    print("Loupe",work,flush=True)
    folder=CACHE/"detail-bench" if bench else PROOF
    names=[f"{CUTS[k][0]:04}-{k}" for k in ORDER if not bench or CUTS[k][0] in TEST]
    page=folder/"index.html"
    if bench:
        # The short strip omits entire chapters. Keep the new voice meter,
        # schedule and both presentations of the chart under test even
        # when the editor runs only this quick round before the print.
        assert all(CUTS[k][0] in TEST for k in ("voice","schedule","chart","stage","phone"))
        import artwork
        artwork.ART=CACHE/"art"
        artwork.ART.mkdir(parents=True,exist_ok=True)
        artwork.mark()
    art=CACHE/"art" if bench else OUT/"Artwork"
    allow={"/Proof/index.html":page,"/Proof/index.html?detail":page,
           "/Artwork/pointer.png":art/"pointer.png"}
    for lang in ("zh","en"):
        for stem in names:
            for suffix in ("-source.png",".png"):
                name=lang+"/"+stem+suffix
                allow["/Proof/"+name]=folder/name
    assert all(path.is_file() for path in allow.values())
    with ThreadingHTTPServer(("127.0.0.1",0),Media) as server:
        server.allow=allow
        server.positions=set()
        thread=Thread(target=server.serve_forever,daemon=True)
        thread.start()
        args=dict(origin=f"http://127.0.0.1:{server.server_port}",names=names)
        try:
            cmd=[str(cli.resolve()),"run","--file",SCRIPT.name,"--args",json.dumps(args),
                 "--browser-session",work.name,"--browser-root",str(work)]
            env=dict(os.environ,CYBERHAND_HOME=str(work/"home"))
            job=subprocess.run(cmd,cwd=SCRIPT.parent,env=env,capture_output=True,
                               encoding="utf-8",timeout=450)
        finally:
            server.shutdown()
            thread.join()
    (work/"report.json").write_text(job.stdout,encoding="utf-8")
    if job.returncode:raise ValueError(job.stderr+" "+job.stdout)
    report=read(work/"report.json")
    assert report["status"]=="ok"
    trials=report["result"]
    assert [t["width"] for t in trials]==[1440,820,390,320]
    assert all(t["count"]==4*len(names) and t["pixels"]>0 for t in trials)
    checked=[test_area(work,folder,t) for t in trials]
    assert all(item["max"]==0 and item["std"]>4 for item in checked)
    (work/"display.json").write_text(json.dumps(checked,indent=2))
    (base/("loupe-bench.txt" if bench else "loupe.txt")).write_text(work.name,encoding="ascii")


if __name__=="__main__":
    p=ArgumentParser(description=__doc__)
    p.add_argument("--bench",action="store_true")
    p.add_argument("--cli",type=Path,default=ROOT/".cache/cli-audit/release/cyberhand.exe")
    a=p.parse_args()
    check(a.cli,a.bench)
