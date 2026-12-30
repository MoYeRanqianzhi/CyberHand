"""A fresh bank of front and distant display loops for All Hands.

These are actual instances of the new bilingual negative. The 3 × 3
central block has eight individual, higher resolution prints around the
exact last frame of the GitHub draft. All inclusive source ranges stay
inside their own cut, and are clustered by similar colours and material.
"""
from argparse import ArgumentParser
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import time

import cv2
import numpy as np

from timeline import CACHE,REEL,REELS,current,read,master_frame
from camera import picture


# The key is the visual family used for casting. Alternating interfaces,
# physical objects and small details near the camera gives more separation
# than adjacent angles on the same desk, especially on a phone.
SCENES={
    "fan":[(5,94)],
    "prompt":[(130,226),(1732,1824),(3980,4076),(5458,5549)],
    "paint":[(295,392),(424,506),(516,603),(645,722),(732,836)],
    "cut":[(915,982),(990,1064),(1061,1136),(1161,1229),(1195,1268)],
    "monitor":[(1250,1333),(1315,1397),(1403,1482),(1490,1569)],
    "files":[(1857,1936),(1913,1992),(1960,2043)],
    "voice":[(2125,2232)],
    "sync":[(2282,2361),(2398,2487),(2536,2648)],
    "eight":[(2922,3032)],
    "tools":[(3052,3131),(3090,3169)],
    "sheet":[(3177,3241),(3261,3349)],
    "deck":[(3360,3441),(3452,3546)],
    "room":[(3553,3624),(3593,3669),(3644,3725),(3697,3771)],
    "stage":[(3775,3839),(3867,3946)],
    "run":[(4104,4186),(4161,4242)],
    "list":[(4250,4329),(4299,4384),(4350,4435)],
    "phone":[(4452,4537),(4502,4588),(4574,4659)],
    "quote":[(4681,4769),(4740,4831)],
    "split":[(4857,4944),(4903,4989)],
    "duplex":[(5021,5115),(5136,5226),(5281,5374),(5328,5409)],
    "point":[(5575,5651)],
    "code":[(5705,5782),(5783,5848),(5847,5918)],
    "compare":[(5924,6018),(5966,6039)],
    "test":[(6046,6137)],
    "glass":[(6151,6242),(6246,6322)]
}
RANGES=tuple(p for group in SCENES.values() for p in group)
FAMILIES=tuple(tuple(RANGES.index(p) for p in group) for group in SCENES.values())
# Screens read by rows, omitting the central draft. None repeat a family.
FACES=[("paint",1),("sheet",1),("phone",1),("cut",2),("voice",0),
       ("code",1),("room",1),("stage",0)]
NEIGHBOURS=tuple(RANGES.index(SCENES[k][i]) for k,i in FACES)
assert len(RANGES)==len(set(RANGES))==64,len(RANGES)
assert len({k for k,i in FACES})==8
for lo,hi in RANGES:
    assert 0<=lo and hi-lo>=59 and current(lo)==current(hi) and hi<REEL["release"],(lo,hi)
DIR=CACHE/"wall"


def take_provenance(lang):
    """Do not silently reuse a stale loop after replacing a take."""
    from expose import receipt
    return {name:sha256(receipt(lang,name).read_bytes()).hexdigest()
            for name in REELS if name!="wall"}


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
    hero=picture(master_frame(lang,REEL["wall"]-1))
    assert hero.shape==(2160,3840,3)
    # Proofs use a low resolution photograph of the same action only if
    # the final compositing negative isn't developed yet. A full build
    # never enters this branch, even when an expensive take is missing.
    studies=defaultdict(list)
    if proof:
        for f in (CACHE/"study"/lang).glob("?????.png"):
            studies[current(int(f.stem))].append(int(f.stem))
        for poses in studies.values():poses.sort()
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
        src=master_frame(lang,n)
        if proof and not src.exists():
            alt=min(studies[current(n)],key=lambda j:abs(j-n))
            src=CACHE/"study"/lang/f"{alt:05}.png"
        frame=picture(src)
        if not proof:assert frame.shape==(2160,3840,3)
        for name,i,f,v,u in jobs[n]:
            save[name][i,f]=cv2.resize(frame,(v,u),interpolation=cv2.INTER_AREA)
    numbers=sorted(jobs)
    with ThreadPoolExecutor(max_workers=4) as workers:
        done=workers.map(print_frame,numbers)
        for i,_ in enumerate(done):
            if (i+1)%200==0:
                print(lang,i+1,"of",len(numbers),round(time.monotonic()-start,1),flush=True)
    for buffer in save.values():buffer.flush()
    if proof:
        info["approximate"]=[n for n in numbers if not master_frame(lang,n).exists()]
    else:
        info["approximate"]=[]
        info["latest_negative"]=max(master_frame(lang,n).stat().st_mtime_ns
                                    for n in numbers+[REEL["wall"]-1])
        info["takes"]=take_provenance(lang)
    # Publish the provenance only after the final frame data is durable.
    temp=output/"new.json"
    temp.write_text(json.dumps(info,indent=2),encoding="utf-8")
    temp.replace(output/"bank.json")
    print(output,round(time.monotonic()-start,2),"seconds",flush=True)


def load(lang,proof):
    path=folder(lang,proof)
    data=read(path/"bank.json")
    assert all(data[k]==v for k,v in recipe(proof).items())
    if not proof:
        assert not data["approximate"]
        assert data["takes"]==take_provenance(lang)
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
