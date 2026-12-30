"""Retain a compact set of editorial stills in Git for the next cut.

Local releases and camera negatives are deliberately ignored. A new editor
should still be able to identify this production, and tell the rejected UI
study from the photographed input. Read the actual checked UHD films, never
a proof renderer or a photograph in another language. Do not open the
ending in the repository until the reader expands the contact sheet.
"""
from argparse import ArgumentParser

from PIL import Image

from continuity import ROOT
from deliver import path
from detail import exact
from inspect_print import certified

STILLS=(119,451,1838,2284,2899,4535,6189,7165,7682,8208,8951,9463)
assert not any(2130<=n<=2215 for n in STILLS)


def gallery(lang):
    movie=path(lang,3840)
    certified(movie)
    dest=ROOT/"docs"/"frames"/f"showtime-{lang}.webp"
    w,h,gap=832,468,10
    rows=len(STILLS)//2
    sheet=Image.new("RGB",(2*w+gap,h*rows+gap*(rows-1)),"#f6f9ff")
    for i,(n,frame) in enumerate(exact(movie,STILLS)):
        assert n==STILLS[i]
        small=frame.resize((w,h),Image.Resampling.LANCZOS)
        sheet.paste(small,(i%2*(w+gap),i//2*(h+gap)))
    assert i+1==len(STILLS)
    sheet.save(dest,quality=92,method=6)
    with Image.open(dest) as check:
        assert check.size==sheet.size
        check.load()
    print(dest,round(dest.stat().st_size/1024),"KiB",flush=True)


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("lang",choices=("zh","en","both"))
    args=p.parse_args()
    for code in (["zh","en"] if args.lang=="both" else [args.lang]):
        gallery(code)
