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
    "prompt":[(130,226),(1732,1824),(2780,2876),(4258,4349)],
    "paint":[(295,392),(424,506),(516,603),(568,647),(645,722),(732,836)],
    "cut":[(915,982),(990,1064),(1061,1136),(1112,1181),(1161,1229),(1195,1268)],
    "monitor":[(1250,1333),(1315,1397),(1403,1482),(1490,1569),(1550,1631)],
    "files":[(1857,1936),(1913,1992),(1960,2043)],
    "tools":[(2052,2131),(2090,2169)],
    "sheet":[(2177,2241),(2227,2303)],
    "deck":[(2285,2367),(2324,2396)],
    "room":[(2403,2474),(2443,2519),(2494,2575),(2547,2621)],
    "stage":[(2625,2689),(2674,2747)],
    "run":[(2904,2986),(2961,3042)],
    "list":[(3050,3129),(3099,3184),(3150,3235)],
    "phone":[(3252,3337),(3302,3388),(3374,3459)],
    "quote":[(3481,3569),(3540,3631)],
    "split":[(3657,3744),(3703,3789)],
    "duplex":[(3821,3915),(3936,4026),(3976,4063),(4081,4174),(4128,4209)],
    "point":[(4375,4451),(4414,4496)],
    "code":[(4505,4582),(4583,4648),(4647,4718)],
    "compare":[(4724,4818),(4766,4839)],
    "test":[(4846,4937)],
    "glass":[(4951,5042),(5046,5122)]
}
RANGES=tuple(p for group in SCENES.values() for p in group)
FAMILIES=tuple(tuple(RANGES.index(p) for p in group) for group in SCENES.values())
# Screens read by rows, omitting the central draft. None repeat a family.
FACES=[("paint",1),("sheet",1),("phone",1),("cut",2),("duplex",1),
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
