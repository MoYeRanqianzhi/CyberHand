"""Select 64 working moments from the new film for 13,411 live monitors.

Proofs can use the compositing camera at low resolution. Final frames are
resampled directly from the rendered UHD negative, never from that proof.
The eight panels touching GitHub have a separate high-density image bank.
Sampling runs in story order to limit seeks and reuse the same source.
"""
from argparse import ArgumentParser
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import time

import numpy as np
import cv2

from continuity import CACHE,REEL,read
from camera import Camera,picture

# Every range is inclusive. Do not borrow the passing illustration or even
# one frame of a dissolve into that window. The end reader checks the same
# constraint independently in the manifest.
RANGES=(
    (286,385),(315,437),(391,506),(578,657),(601,674),(725,809),(791,854),(947,1036),
    (1106,1179),(1204,1292),(1364,1458),(1405,1510),(1526,1618),(1565,1658),(1600,1680),(1663,1765),
    (1717,1812),(1783,1866),(1857,1950),(1916,2000),(2072,2123),(2240,2303),(2284,2356),(2313,2371),
    (2484,2578),(2568,2651),(2656,2738),(2713,2809),(2864,2946),(2906,2990),(2950,3024),(3012,3100),
    (3067,3141),(3181,3260),(3295,3372),(3344,3436),(3397,3470),(3621,3690),(3712,3799),(3857,3925),
    (3973,4024),(4064,4104),(4131,4190),(4233,4288),(4643,4728),(4697,4782),(4862,4949),(5024,5117),
    (5218,5313),(5298,5364),(5419,5490),(5688,5761),(5822,5895),(5920,6013),(6151,6193),(6302,6388),
    (6427,6480),(6508,6605),(6669,6776),(6902,6973),(7005,7098),(7072,7163),(7282,7335),(7405,7507),
)
NEIGHBOURS=(31,11,44,60,18,41,35,7)
assert len(RANGES)==64 and len(set(RANGES))==64
for lo,hi in RANGES:
    assert lo<hi<REEL["wall"] and (hi<2130 or lo>2215)
assert len(set(NEIGHBOURS))==8
DIR=CACHE/"wall"
REELS=CACHE/"frames"


def master_frame(lang,n):
    return REELS/lang/f"{n:05}.png"


def folder(lang,proof):
    return DIR/("study" if proof else "master")/lang


def settings(proof):
    # 1536 layers per array, below the 2048-layer limit on the render GPU.
    return ((320,180,16),(640,360,16)) if proof else ((512,288,48),(1600,900,60))


def recipe(proof):
    (w,h,d),(a,b,k)=settings(proof)
    return dict(clips=[list(p) for p in RANGES],near=list(NEIGHBOURS),
                size=[w,h,d],focus=[a,b,k],proof=proof)


def make(lang="zh",proof=True):
    output=folder(lang,proof)
    output.mkdir(parents=True,exist_ok=True)
    start=time.monotonic()
    info=recipe(proof)
    w,h,d=info["size"]
    a,b,k=info["focus"]
    # The centre monitor comes straight from the final draft. For proof
    # renders capture it at greater density than the surrounding screens.
    if proof:
        cam=Camera(lang,1920,capacity=615,proof=True)
        hero=cam.frame(REEL["wall"]-1)
        cam.lib.empty()
        cam.ctx.release()
        del cam
        cam=Camera(lang,800,capacity=1110,proof=True)
    else:
        hero=picture(master_frame(lang,REEL["wall"]-1))
        assert hero.shape==(2160,3840,3)
    # Invalidate a previous completion marker before writing any arrays.
    # A power interruption cannot leave half of two shoots paired up.
    (output/"bank.json").unlink(missing_ok=True)
    np.save(output/"hero.npy",hero)
    info["hero"]=sha256(hero.tobytes()).hexdigest()
    save={}
    jobs=defaultdict(list)
    for name,indexes,v,u,count in [("works",range(64),w,h,d),("near",NEIGHBOURS,a,b,k)]:
        save[name]=np.lib.format.open_memmap(output/(name+".npy"),"w+",np.uint8,
                                            (len(indexes),count,u,v,3))
        for i,j in enumerate(indexes):
            lo,hi=RANGES[j]
            for f,n in enumerate(np.rint(np.linspace(lo,hi,count)).astype(int)):
                jobs[int(n)].append((name,i,f,v,u))
    def print_frame(n):
        frame=cam.frame(n) if proof else picture(master_frame(lang,n))
        if not proof:assert frame.shape==(2160,3840,3)
        for name,i,f,v,u in jobs[n]:
            save[name][i,f]=cv2.resize(frame,(v,u),interpolation=cv2.INTER_AREA)
    numbers=sorted(jobs)
    with ThreadPoolExecutor(max_workers=4) as workers:
        done=(map(print_frame,numbers) if proof else workers.map(print_frame,numbers))
        for i,_ in enumerate(done):
            if (i+1)%200==0:
                print(lang,i+1,"of",len(numbers),round(time.monotonic()-start,1),flush=True)
    for buffer in save.values():buffer.flush()
    if proof:
        info["approximate"]=list(sorted(cam.uncut))
    else:
        info["approximate"]=[]
        info["latest_negative"]=max(master_frame(lang,n).stat().st_mtime_ns
                                    for n in numbers+[REEL["wall"]-1])
    # Publish the provenance only after the final frame data is durable.
    temp=output/"new.json"
    temp.write_text(json.dumps(info,indent=2),encoding="utf-8")
    temp.replace(output/"bank.json")
    print(output,round(time.monotonic()-start,2),"seconds",flush=True)


def load(lang,proof):
    path=folder(lang,proof)
    data=read(path/"bank.json")
    assert all(data[k]==v for k,v in recipe(proof).items())
    if not proof:assert not data["approximate"]
    arrays=[]
    for name in ["works","near","hero"]:
        arrays.append(np.load(path/(name+".npy"),mmap_mode="r"))
    assert sha256(arrays[-1].tobytes()).hexdigest()==data["hero"]
    return arrays


if __name__=="__main__":
    parser=ArgumentParser()
    parser.add_argument("lang",choices=["zh","en","both"])
    parser.add_argument("--proof",action="store_true")
    args=parser.parse_args()
    for lang in (["zh","en"] if args.lang=="both" else [args.lang]):
        make(lang,args.proof)
