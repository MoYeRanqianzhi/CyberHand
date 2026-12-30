"""Pixel tests against the Harness readbacks, independent of OpenGL.

Compare in display space, *before* subsampling or compressing for delivery.
The comparison includes every shadow pixel as well as the caret, labels,
attachment and activation glints. No cursor is travelling over these holds.
"""
from argparse import ArgumentParser
import json

import numpy as np
from camera import Camera, picture
from continuity import CACHE, EDITOR_REV, EDITOR, NATIVE, read

HOLDS={"lead":226,"review":57,"fix":96,"go":39,"build":51}


def reference(lang,key,i):
    baseline=read(NATIVE/"baseline.json")
    assert baseline["revision"]==EDITOR_REV and baseline["scale"]==5
    x,y,r,b=baseline["rect"]
    shape=(b-y,r-x,4)
    ui=np.fromfile(NATIVE/(lang+"-"+key)/f"{i:04}.rgba",np.uint8).reshape(shape)
    desktop=np.fromfile(NATIVE/"desktop.bgra",np.uint8).reshape(shape)[:,:,2::-1]
    # The integer rounding rule is the one used by the native preview.
    pixels=ui[:,:,:3]+((255-ui[:,:,3:].astype(np.uint16))*desktop+127)//255
    return (x,y,r,b),np.minimum(pixels,255).astype(np.uint8)


def check(on_disk=False):
    result={}
    for lang in ["zh","en"]:
        if not on_disk:
            cam=Camera(lang,3840,capacity=400,proof=False)
        for key,i in HOLDS.items():
            (x,y,r,b),expected=reference(lang,key,i)
            n=EDITOR[key][0]+i
            frame=picture(CACHE/"frames"/lang/f"{n:05}.png") if on_disk else cam.frame(n)
            assert frame.shape==(2160,3840,3)
            diff=np.abs(frame[y:b,x:r].astype(np.int16)-expected)
            row={"n":n,"mean_abs":round(diff.mean(),6),"max":int(diff.max()),
                 "over_one":int((diff>1).sum())}
            print(lang,key,row,flush=True)
            result[lang+"-"+key]=row
            # A single level of round-off is allowed at the FP16 output
            # stage. Guard against a constant bias as well as edge errors.
            assert row["max"]<=1 and row["mean_abs"]<.06
        if not on_disk:
            cam.lib.empty()
            cam.ctx.release()
    (CACHE/("registered.json" if on_disk else "hold.json")).write_text(json.dumps(result,indent=2))
    return result


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("--frames",action="store_true",help="Inspect the written negative")
    check(p.parse_args().frames)
