"""Retain a compact set of editorial stills in Git for the next cut.

Local releases and camera negatives are deliberately ignored. Keep a visual
record of all four deliveries without a dependency on local video files.
Read only checked UHD prints in that language. In the README keep the
long pullback inside a disclosure so it stays a surprise on first viewing.
"""
from argparse import ArgumentParser

from PIL import Image

from timeline import ROOT,FRAMES
from deliver_hands import path
from details import exact
from screen_print import certified

# The finished picture and its reuse in the suite sit opposite each
# other. Each subsequent pair shows a change in scale or a result.
STILLS=(60,184,608,701,861,970,1062,1551,1944,2182,2440,2647,2708,2998,
        3122,3404,3500,3644,3829,3911,4206,4751,5905,6240,6764,7201)
assert len(STILLS)%2==0 and tuple(sorted(set(STILLS)))==STILLS
assert 0<=STILLS[0]<STILLS[-1]<FRAMES


def gallery(lang):
    movie=path(lang,3840)
    certified(movie)
    dest=ROOT/"docs"/"frames"/"hands"/f"film-{lang}.webp"
    dest.parent.mkdir(parents=True,exist_ok=True)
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
