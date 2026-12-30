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

from compare import ORDER
from continuity import ROOT, CACHE, OUT, read
from deliver import TEST
from detail import PROOF, CUTS
from screening import Media

SCRIPT=ROOT/"launch/player/check-loupe.js"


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
    # A 144 x 144 patch around the numerals is large enough to include
    # several distinct strokes. The 2-D search accounts for the optical
    # anchoring, scrollbar width and integer device-pixel snapping.
    x=round((area["left"]+.5*area["width"])*d)-72
    y=round((area["top"]+.5*area["height"])*d)-72
    patch=actual[y:y+144,x:x+144]
    assert patch.shape==(144,144,3)
    score=cv2.matchTemplate(crop,patch,cv2.TM_SQDIFF)
    u,v=cv2.minMaxLoc(score)[2]
    expected=crop[v:v+144,u:u+144]
    error=cv2.absdiff(expected,patch)
    print(width,"px",d,"dppx",u,v,"std",round(patch.std(),2),"max",error.max(),
          "mean",round(error.mean(),4),flush=True)
    return dict(width=width,x=int(u),y=int(v),max=int(error.max()),std=round(float(patch.std()),2))


def check(cli,bench):
    base=CACHE/"screening"
    base.mkdir(exist_ok=True,parents=True)
    work=Path(mkdtemp(prefix="loupe-bench-" if bench else "loupe-",dir=base))
    print("Loupe",work,flush=True)
    folder=CACHE/"detail-bench" if bench else PROOF
    names=[f"{CUTS[k][0]:04}-{k}" for k in ORDER if not bench or CUTS[k][0] in TEST]
    page=folder/"index.html"
    allow={"/Proof/index.html":page,"/Proof/index.html?detail":page,
           "/Artwork/pointer.png":OUT/"Artwork/pointer.png"}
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
                               encoding="utf-8",timeout=240)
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
    p.add_argument("--cli",type=Path,default=ROOT/".cache/cargo/release/cyberhand.exe")
    a=p.parse_args()
    check(a.cli,a.bench)
