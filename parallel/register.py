"""Check filmed desktop holds against the independent Harness captures.

The source is the product's premultiplied RGBA plus the actual wallpaper
seen by its refraction pass. Test every quiet and every typing position
in the locked-off section, then audit the shipping codec separately.
"""
import json
import numpy as np
from timeline import CACHE, EDITOR, master_frame
from rooms import cards
from camera import picture
import check_native


def verify():
    report={}
    original=check_native.NATIVE
    try:
        for lang in ("zh","en"):
            for name,(start,_) in EDITOR.items():
                check_native.NATIVE=cards(name)
                rows=[]
                for offset in range(27,85):
                    (x,y,r,b),expected=check_native.reference(lang,name,offset)
                    n=start+offset
                    frame=picture(master_frame(lang,n))
                    assert frame.shape==(2160,3840,3)
                    diff=np.abs(frame[y:b,x:r].astype(np.int16)-expected)
                    rows.append(dict(frame=n,peak=int(diff.max()),mean=float(diff.mean())))
                group=report[lang+"-"+name]=dict(rect=[x,y,r,b],frames=rows,
                                  peak=max(v["peak"] for v in rows))
                print(lang,name,len(rows),"holds, maximum",group["peak"],flush=True)
                assert group["peak"]<=1 and all(r["mean"]<.06 for r in rows)
    finally:
        check_native.NATIVE=original
    (CACHE/"registered.json").write_text(json.dumps(report,indent=2),encoding="utf-8")


if __name__=="__main__":verify()
