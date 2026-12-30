"""Prepare the bilingual offline loupe, separately from any publishable art.

The saved RGB pair is the same rectangle on either side of the output
codec. A decoded crop has already gone through colour conversion and H.264.
For an honest comparison, the other side must be the actual composited
negative, not a fresh rasterization of the type or an isolated UI layer.
"""
from argparse import ArgumentParser
from hashlib import sha256
import json

import numpy as np
from PIL import Image

from timeline import CACHE,HERE,master_frame,REELS,read
from details import CUTS,PROOF,stamp
from deliver_hands import TEST
from screen_print import certified
from expose import read_log,receipt,fingerprint,ready

TEMPLATE=HERE/"loupe.html"
ORDER=("input","brush","splice","inside","voice","schedule","chart","hands","stage","command","phone",
       "persistent","rust","pointer","screens")
assert set(ORDER)==set(CUTS)


def contrast(before,after):
    """Measure the same adjacent pixels on both sides of the codec.

    A whole-frame score gives large areas of paper and sky most of the
    weight. Select strong transitions in the source *only* so a lost
    stroke is still counted. Keep the sign for error measurements. A
    dark-to-light step reversed by a one-pixel shift must not match.
    The values are differences in 8-bit display luma, not percentages
    of perceived sharpness and not a measurement of colour fidelity.
    """
    assert before.mode==after.mode=="RGB" and before.size==after.size
    def steps(image):
        rgb=np.asarray(image,dtype=np.float32)
        y=.2126*rgb[:,:,0]+.7152*rgb[:,:,1]+.0722*rgb[:,:,2]
        return np.concatenate([np.diff(y,axis=i).ravel() for i in (0,1)])
    original=steps(before)
    keep=np.abs(original)>=32
    a=original[keep]
    b=steps(after)[keep]
    assert len(a)>0
    error=np.abs(a-b)
    return dict(pairs=len(a),source_mean=round(float(np.abs(a).mean()),3),
                decoded_mean=round(float(np.abs(b).mean()),3),
                mean_abs_error=round(float(error.mean()),3),
                p95_abs_error=round(float(np.percentile(error,95)),3),
                reversed_or_flat=int(np.count_nonzero(a*b<=0)))


def edge_report(lang,manifest):
    """Recheck the two saved PNGs during handoff, after browser testing.

    Use the signed-off negative for the source rectangle and the RGB
    digest recorded at the exact presentation time for the decoded one.
    The viewer's 1:1 test covers display scaling, a separate question.
    """
    stats={}
    for mark in manifest["crops"]:
        key=mark["key"]
        n,x,y,w,h,*_=CUTS[key]
        assert (n,[x,y,w,h])==(mark["n"],mark["rect"])
        stem=f"{n:04}-{key}"
        with (Image.open(master_frame(lang,n)) as frame,
              Image.open(PROOF/lang/(stem+"-source.png")) as before,
              Image.open(PROOF/lang/(stem+".png")) as after):
            assert before.size==(w,h)
            assert before.tobytes()==frame.crop((x,y,x+w,y+h)).tobytes()
            assert sha256(after.tobytes()).hexdigest()==mark["rgb_sha256"]
            stats[key]=contrast(before,after)
    assert set(stats)==set(CUTS)
    return dict(units="8-bit BT.709 luma steps",source_min_abs=32,
                neighbours=["right","below"],crops=stats)


def pairs(lang,bench):
    dest=(CACHE/"detail-bench" if bench else PROOF)/lang
    if not bench:
        manifest=read(dest/"frames.json")
        report=certified(PROOF.parent/manifest["source"])
        assert report["sha256"]==manifest["sha256"]
        assert report["lang"]==lang and report["width"]==3840
        measured={s["key"]:s for s in manifest["crops"]}
    views=[]
    for key in ORDER:
        n,x,y,w,h,zh,en=CUTS[key]
        if bench and n not in TEST:continue
        # Bind the raw half to its signed-off reel. The negative might
        # have been rerendered since the movie was made. Reject stale
        # comparisons, even if the dimensions and file names match.
        part=next(k for k,(lo,hi) in REELS.items() if lo<=n<hi)
        log=read_log(receipt(lang,part),fingerprint(lang,part))
        assert ready(lang,n,log,True)
        source=master_frame(lang,n)
        name=f"{n:04}-{key}"
        with Image.open(dest/(name+".png")) as crop:
            assert crop.mode=="RGB" and crop.size==(w,h)
            if not bench:
                assert source.stat().st_mtime_ns<=(PROOF.parent/report["file"]).stat().st_mtime_ns
                mark=measured[key]
                assert (mark["n"],mark["rect"])==(n,[x,y,w,h])
                assert mark["rgb_sha256"]==sha256(crop.tobytes()).hexdigest()
        with Image.open(source) as frame:
            assert frame.size==(3840,2160) and frame.mode=="RGB"
            before=frame.crop((x,y,x+w,y+h))
        original=dest/(name+"-source.png")
        before.save(original,compress_level=5)
        with Image.open(original) as saved:
            assert saved.tobytes()==before.tobytes()
        views.append(dict(id=key,name=name,n=n,time=stamp(n),size=[w,h],title=[zh,en]))
    return views


def build(bench):
    zh,en=map(lambda lang:pairs(lang,bench),("zh","en"))
    assert zh==en and len(zh)==(sum(n in TEST for n,*_ in CUTS.values()) if bench else len(CUTS))
    template=TEMPLATE.read_text(encoding="utf-8")
    token="/*VIEWS*/null"
    data=json.dumps(zh,ensure_ascii=False,separators=(",",":"))
    assert template.count(token)==1 and "</script" not in data
    dest=(CACHE/"detail-bench" if bench else PROOF)/"index.html"
    dest.write_text(template.replace(token,data),encoding="utf-8")
    print(dest,len(zh)*2,"lossless comparisons",flush=True)


if __name__=="__main__":
    p=ArgumentParser(description=__doc__)
    p.add_argument("--bench",action="store_true")
    build(p.parse_args().bench)
