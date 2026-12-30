"""Prepare the bilingual offline loupe, separately from any publishable art.

The saved RGB pair is the same rectangle on either side of the output
codec. A decoded crop has already gone through colour conversion and H.264.
For an honest comparison, the other side must be the actual composited
negative, not a fresh rasterization of the type or an isolated UI layer.
"""
from argparse import ArgumentParser
from hashlib import sha256
import json

from PIL import Image

from continuity import CACHE, ROOT, read
from detail import CUTS, PROOF, stamp
from deliver import TEST
from inspect_print import certified
from mosaic import master_frame
from negative import REELS, read_log, receipt, fingerprint, ready

TEMPLATE=ROOT/"launch"/"loupe.html"
ORDER=("input","footer","rust","pointer","persistent","screens")
assert set(ORDER)==set(CUTS)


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
    assert zh==en and len(zh)==(3 if bench else 6)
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
