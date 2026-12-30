"""Expose the two production edits into resumable, lossless UHD reels.

A single graphics context owns the edit and its negative. The CPU can
compress several already-read images concurrently. The bounded queue puts
back pressure on the camera before video memory or RAM can grow unbounded.
A study frame is never an acceptable source here. Each reel has a receipt
of its camera inputs and a SHA-256 for every finished lossless frame.
"""
from argparse import ArgumentParser
from collections import deque
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
from pathlib import Path
import time

import cv2
import numpy as np

from camera import Camera
from continuity import CACHE, ROOT, OPTICS, NATIVE, EDITOR, REEL, site
from mosaic import master_frame, folder

HERE=ROOT/"launch"
# Split the tablet handoff and provider sequence at their exact cuts so
# a fresh shoot of the moving glass need not invalidate a held CLI window.
PARTS={**REEL,"handoff":REEL["deliver"]+153,"voice":REEL["connect"]+225}
ORDER=sorted(PARTS,key=PARTS.get)
REELS={name:(PARTS[name],PARTS[end]) for name,end in zip(ORDER,ORDER[1:])}
COMMON=["negative","continuity","camera","cut","paint","arrival"]
OFFICE=["relay","sheets"]
SUITE=OFFICE+["suite","console"]
WEB=SUITE+["inspect_site"]
DEV=WEB+["build","test_take"]
SOURCES={
    "brief":[],"files":[], "data":OFFICE,"team":OFFICE, "intro":SUITE,"edit":SUITE,
    "run":WEB,"review":WEB,"fix":WEB,"deliver":WEB,"handoff":WEB, "stage":DEV,
    "source":DEV,"coding":DEV,"brand":DEV, "connect":DEV+["release_scene"],
    "voice":DEV+["release_scene"],"github":DEV+["release_scene"],
    "wall":["finale","mosaic","lockup"],
}
assert set(REELS)==set(SOURCES)
assert REELS["wall"][1]==9900
STAMP=CACHE/"takes"
SHUTTER=.366


def samples(n):
    # Negative photography already integrates the moving 3D scene.
    # Use a separate shutter only where editorial content is also moving.
    for name,(start,length) in EDITOR.items():
        if start<=n<start+length:
            t=n-start
            submit=dict(lead=302,review=192,fix=164,go=106,build=119)[name]
            # The review's exterior heading stops moving on frame 36.
            # A single sample preserves the direct RGBA readback, whereas
            # accumulating five copies into FP16 can cost a quantization
            # level even when every sample is exactly the same.
            if t<(37 if name=="review" else 27) or t>=submit-64:return 5
            return 1
    if n<225:return 11 if n<101 or n>158 else 5
    if n<1350:return 7
    if n<2025:return 11 if 1650<=n<1802 or n>=1860 else 7
    if n<2475:return 15 if 2183<=n<=2307 or n>2363 else 9
    if n<2813:return 1
    if n<3600:return 11 if n<2941 or 3050<=n<=3178 or 3376<n<3510 else 7
    if n<4613:return 9 if 3955<=n<=4311 else 7
    if n<6413:return 13 if 5519<=n<=5624 else 7
    if n<6638:return 5
    if n<6863:return 1
    if n<7538:return 7
    if n<7763:return 3 if n<7605 or n>7740 else 1
    if n<7988:return 7
    if n<8438:return 3
    if n<8775:return 7 if n<8740 else 1
    if n<9300:return 11
    if n<9495:return 9
    if n<9628:return 5
    return 1


def fingerprint(lang,part):
    # Local takes are intentionally separate from the repository. Include
    # the generated plate indices so a retake changes the receipt, too.
    files=[HERE/(name+".py") for name in COMMON+SOURCES[part]]
    files+=[HERE/"gl"/name for name in ("output.frag","paper.frag","print.frag","plane.vert")]
    files+=[ROOT/"film/gl/full.vert",NATIVE/"baseline.json",NATIVE/"keys.json",NATIVE/"labels.json",
            HERE/"briefing.json",CACHE.parent/"optics/desk-print.png"]
    if part=="stage":files+=[HERE/"gl/stage.frag"]
    if part=="wall":
        files+=[ROOT/"film/geometry.py",ROOT/"film/gl/wall.vert",HERE/"gl/fuse.frag",
                HERE/"gl/tiles.frag",folder(lang,False)/"bank.json"]
    if part in ("files","team"):files+=[CACHE/"guides"/(lang+".wav")]
    if part=="team":files+=[CACHE.parent/"sail.png"]
    if part=="edit":files+=[CACHE/"sound/ensemble.wav",CACHE/"sound/effects.wav"]
    if part in ("run","review","fix","deliver","handoff","connect","team"):
        files+=[CACHE/"site.txt"]+list((HERE/"site").glob("*.js"))
        for fixed in (False,True):
            files+=[f for f in site(lang,fixed).rglob("*") if f.is_file()]
    if part=="coding":
        files+=[CACHE/(CACHE/"source.txt").read_text(encoding="utf-8").strip()/"take.json"]
    h=sha256(f"{lang} {part} {REELS[part]}".encode("ascii"))
    for file in sorted(set(files)):
        h.update(file.relative_to(ROOT).as_posix().encode("utf-8"))
        h.update(file.read_bytes())
    # Only the actual referenced ranges need to be ready for this reel.
    # Key frames used as still photographs are also part of the receipt.
    still=[0,33,62,96,111,143,165,192,220,261,285,313,337]
    plate={"brief":("eight",[62]),"files":("eight",range(143)),"data":("eight",still),
           "team":("eight",still),"intro":("eight",range(338)),"edit":("eight",range(338)),
           "run":("eight",[337]),"handoff":("eight",range(338)),"stage":("eight",[337]),
           "source":("code",range(225)),"brand":("glass",range(225)),
           "voice":("duet",range(450)),"wall":("closing",range(405))}
    if part in plate:
        shot,indices=plate[part]
        for index in indices:
            file=OPTICS/shot/f"{index:04}.png"
            stat=file.stat()
            h.update(f"{shot}/{index} {stat.st_size} {stat.st_mtime_ns}".encode("ascii"))
    return h.hexdigest()


def write_frame(path,a):
    assert a.dtype==np.uint8 and a.shape==(2160,3840,3)
    ok,png=cv2.imencode(".png",cv2.cvtColor(a,cv2.COLOR_RGB2BGR))
    if not ok:raise OSError(path)
    job=path.with_suffix(".writing")
    job.write_bytes(png)
    job.replace(path)
    return len(png),sha256(png).hexdigest()


def read_log(path,digest):
    if not path.is_file():return {}
    lines=path.read_text(encoding="ascii").splitlines()
    if not lines or lines[0]!=digest:return {}
    seen={}
    for line in lines[1:]:
        parts=line.split()
        if len(parts)==3 and len(parts[2])==64:
            seen[int(parts[0])]=(int(parts[1]),parts[2])
    return seen


def receipt(lang,name):
    return STAMP/lang/(name+".sha256")


def ready(lang,n,seen,verify):
    if n not in seen:return False
    path=master_frame(lang,n)
    if not path.is_file() or path.stat().st_size!=seen[n][0]:return False
    return not verify or sha256(path.read_bytes()).hexdigest()==seen[n][1]

def expose(c,part,workers,verify=False,replace=False):
    lang=c.lang
    log=receipt(lang,part)
    log.parent.mkdir(exist_ok=True,parents=True)
    digest=fingerprint(lang,part)
    seen={} if replace else read_log(log,digest)
    lo,hi=REELS[part]
    todo=[n for n in range(lo,hi) if not ready(lang,n,seen,verify)]
    if verify and todo:
        raise ValueError(f"{lang}/{part}: {len(todo)} mismatched frames, starting at {todo[0]}")
    if not todo:
        print(lang,part,"checked",hi-lo,"frames",flush=True)
        return
    master_frame(lang,lo).parent.mkdir(exist_ok=True,parents=True)
    if not seen:log.write_text(digest+"\n",encoding="ascii")
    active=deque()
    begin=time.monotonic()
    total=0
    c.lib.empty()
    print(lang,part,"initial",todo[0],"remaining",len(todo),flush=True)
    with log.open("a",encoding="ascii") as out, ThreadPoolExecutor(max_workers=workers) as pool:
        def collect():
            nonlocal total
            i,n,job=active.popleft()
            size,key=job.result()
            out.write(f"{n} {size} {key}\n")
            total+=size
            if i%24==0 or i==len(todo):out.flush()
            if i%120==0 or i==len(todo):
                dt=time.monotonic()-begin
                print(lang,part,n,i,"of",len(todo),round(i/dt,2),"fps",
                      round(total/2**20,1),"MiB",round(c.lib.resident/2**20),"in cache",
                      round(dt,2),"s",flush=True)
        for at,n in enumerate(todo,1):
            image=c.frame(n,SHUTTER,samples(n))
            error=c.ctx.error
            if error!="GL_NO_ERROR" or c.uncut:
                raise RuntimeError((part,n,error,c.uncut))
            active.append((at,n,pool.submit(write_frame,master_frame(lang,n),image)))
            if len(active)>=workers+4:collect()
        while active:collect()
    if digest!=fingerprint(lang,part):
        raise RuntimeError(f"{part} inputs changed while exposing")


def main():
    p=ArgumentParser(description=__doc__)
    p.add_argument("lang",choices=["zh","en","both"])
    p.add_argument("reels",nargs="+",choices=[*REELS,"before-wall","all"])
    p.add_argument("--verify",action="store_true",help="Read every written byte without rendering")
    p.add_argument("--replace",action="store_true",help="Replace whole selected reels")
    p.add_argument("--workers",type=int,default=7)
    p.add_argument("--capacity",type=int,default=1400,help="Artwork cache in MiB")
    arg=p.parse_args()
    assert 1<=arg.workers<=20 and not(arg.replace and arg.verify)
    parts=list(REELS) if arg.reels==["all"] else (
          list(REELS)[:-1] if arg.reels==["before-wall"] else arg.reels)
    assert all(k in REELS for k in parts)
    for lang in (["zh","en"] if arg.lang=="both" else [arg.lang]):
        cam=Camera(lang,3840,proof=False,capacity=arg.capacity)
        for part in parts:
            expose(cam,part,arg.workers,arg.verify,arg.replace)
        cam.lib.empty()
        cam.ctx.release()
        del cam


if __name__=="__main__":main()
