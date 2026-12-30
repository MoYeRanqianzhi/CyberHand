"""Check every thumbnail in the two final monitor banks against its negative.

The director excluded the passing illustration from *all* of the monitors.
Checking the list of allowed takes alone would miss old pixels in a reused
array. Reconstruct the expected frame indices independently and compare the
actual mapped bytes, including the eight large neighbouring screens. This
is a CPU-only pass. It can run during the final glass exposures.
"""
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from hashlib import file_digest
import json

import cv2
import numpy as np

from camera import picture
from continuity import CACHE, REEL, read
from finale import projectors
from mosaic import folder, load, master_frame


def audit(lang):
    directory=folder(lang,False)
    info=read(directory/"bank.json")
    works,near,hero=load(lang,False)
    panels=projectors()
    casts=panels[:,4].astype(int)
    assert len(panels)==13411 and len(np.unique(panels[:,:2],axis=0))==len(panels)
    assert set(casts)==set(range(73)) and np.all(np.bincount(casts)[64:]==1)
    assert np.all(panels[casts==64,:3]==0)
    centre=REEL["wall"]-1
    assert hero.shape==(2160,3840,3)
    assert np.array_equal(hero,picture(master_frame(lang,centre)))

    # A scene may feed more than one projector. Group expected images
    # by negative frame to avoid repeated PNG decompression. Python's
    # integer-ratio round mirrors ties to even in the sampling recipe.
    jobs=defaultdict(list)
    clips=info["clips"]
    assert len(clips)==len(works)==64 and len(near)==8
    for layers,cast in ((works,range(len(clips))),(near,info["near"])):
        for strip,index in zip(layers,cast,strict=True):
            a,b=clips[index]
            assert 0<=a<b<centre and (b<2130 or a>2215)
            for i,expected in enumerate(strip):
                n=round((a*(len(strip)-1-i)+b*i)/(len(strip)-1))
                jobs[n].append(expected)
    assert len(jobs)==2925 and sum(map(len,jobs.values()))==64*48+8*60

    def match(n):
        frame=picture(master_frame(lang,n))
        assert frame.shape==hero.shape
        for expected in jobs[n]:
            h,w,_=expected.shape
            got=cv2.resize(frame,(w,h),interpolation=cv2.INTER_AREA)
            if not np.array_equal(got,expected):
                raise ValueError((lang,n,w,h,"monitor pixels differ"))
    with ThreadPoolExecutor(max_workers=4) as pool:
        for i,_ in enumerate(pool.map(match,sorted(jobs)),1):
            if i%750==0:print(lang,i,"of",len(jobs),flush=True)

    stamp=max(master_frame(lang,n).stat().st_mtime_ns for n in [centre,*jobs])
    assert info["latest_negative"]==stamp
    hashes={}
    for name in ("bank.json","works.npy","near.npy","hero.npy"):
        with (directory/name).open("rb") as handle:
            hashes[name]=file_digest(handle,"sha256").hexdigest()
    report=dict(lang=lang,panels=len(panels),sources=len(jobs),centre=centre,
                layers=sum(map(len,jobs.values())),sha256=hashes)
    (CACHE/"wall"/("audit-"+lang+".json")).write_text(json.dumps(report,indent=2))
    print(lang,report["layers"],"layers and the draft match",flush=True)
    return hashes


if __name__=="__main__":
    zh,en=map(audit,("zh","en"))
    # These sources include language-specific work, even in the small
    # panels. A copied bank from the other release must fail inspection.
    assert all(value!=en[name] for name,value in zh.items())
