"""Common shot dispatch and contact-sheet camera. Temporal integration
is selected per shot in expose.py. Studies never enter the final negative.
"""
from argparse import ArgumentParser
from pathlib import Path
import time

from PIL import Image, ImageDraw

from timeline import (CACHE, REEL, REELS, EDITOR, FPS, film_camera, current, read)


def shot(c):
    name = current(c.index)
    if name in EDITOR or name in ("open","water"):
        import paintroom
        if name=="water":return paintroom.water(c)
        if name=="open":return paintroom.prism(c)
        return paintroom.prompt(c,name)
    if name=="cut":
        from rushes import edit
        return edit(c)
    if name in ("voice","sync","eight"):
        from showtime import change
        return change(c,name)
    if name in ("read","guide","desk","burst","stage"):
        from stagecraft import show
        return show(c,name)
    if name in ("run","crawl","compare","quote"):
        from shopping import shop
        return shop(c,name)
    if name=="wall":
        from dissolve import finale
        return finale(c)
    from developer import develop
    return develop(c,name)


def render(c,n,steps=1):
    frame=c.frame(n,.39,steps,draw=shot)
    error=c.ctx.error
    if error!="GL_NO_ERROR":
        raise RuntimeError((n,error))
    if not c.proof and c.uncut:
        raise ValueError(c.uncut)
    return frame


def study():
    p=ArgumentParser()
    p.add_argument("lang",choices=["zh","en"])
    p.add_argument("frames",nargs="+",type=int)
    p.add_argument("--width",type=int,default=1280)
    p.add_argument("--steps",type=int,default=1)
    p.add_argument("--folder",default="study")
    p.add_argument("--master",action="store_true")
    q=p.parse_args()
    path=CACHE/q.folder/q.lang
    path.mkdir(exist_ok=True,parents=True)
    cam=film_camera()(q.lang,q.width,proof=not q.master,capacity=1540)
    for n in q.frames:
        a=time.monotonic()
        rgb=render(cam,n,q.steps)
        Image.fromarray(rgb).save(path/f"{n:05}.png",compress_level=1)
        print(current(n),n,"s",round(time.monotonic()-a,3),"unready",cam.uncut,flush=True)


if __name__=="__main__":
    study()
