"""A script, an independent Harness, and the hands that develop the hands.

The source plane, point probe and terminal were already verified against
a clean Rust checkout. Reshoot their original geometries on the new clock
so all moving UI layers keep this film's shutter. No duplicated movie
segment or OCR approximation is involved. Only the optical backgrounds
use the original Cycles exposure times.
"""
from contextlib import contextmanager
import json
from hashlib import sha256
import subprocess

from timeline import (ROOT,REEL,REELS,NATIVE,read,clamp,mix,ease,ramp,window)
from rooms import wallpaper
from shopping import COMMAND,evidence
from paint import BLACK,SUB,TEAL,BLUE,HAIR
from arrival import SPECTRUM,OCEAN
import build
import release_scene
import continuity as rehearsal


def endpoints(c,t):
    """The CLI uses real top-level fields from the private result.
    On the right replay the product overlay, with its original background.
    The two surfaces are intentionally not wired together.
    """
    with wallpaper(c,"buy"):
        c.start(base="#dce6ff",still=.285*(1-ramp(t,99,153)),scale=1.26,soft=5.,shine=.43)
    a=window(t,-3,19,125,151)
    b=window(t,12,36,128,153)
    c.camera(960,540,.933+.057*ease(t,0,139),.059-.109*ramp(t,0,151),
             .028,.017-.032*ramp(t,0,146),.004)
    c.text(960,155,c.L("CLI 和 Harness，可以分开用。","CLI and Harness work independently."),
            c.L(79,75),BLACK,672,a=a,maxw=1710)
    with c.place(483-167*(1-a),561,.98,alpha=a):
        c.text(0,-214,"CLI",103,BLUE,700,face="brand",stops=OCEAN)
        c.glass(0,37,842,246,r=35,thickness=14,dye=.76,frost=24,shadow=49)
        c.icon("shell",-361,-35,30,TEAL)
        c.text(-329,-35,"Terminal",24,BLACK,625,"l")
        c.icon("more",369,-35,26,SUB)
        c.line(-378,-3,378,-3,HAIR)
        c.text(-364,47,"> "+COMMAND,34,BLACK,549,"l","mono",track=0)
        data=evidence(c.lang)[0]
        r=json.dumps({k:data[k] for k in ["checked","blue","available"]},separators=(",",":"))
        c.text(-364,109,r,26,TEAL,547,"l","mono",track=0,a=ramp(t,26,45))
        c.text(0,293,c.L("用脚本批量处理。","Automate batch jobs."),43,BLACK,609)
    with c.place(1437+160*(1-b),561,.98,alpha=b):
        c.text(0,-214,"Harness",103,BLUE,700,face="brand",stops=SPECTRUM)
        with c.place(0,49,.646,origin=(960,561)),wallpaper(c,"buy"):
            c.native("buy",frame=min(114,max(0,c.index-REEL["two"]-23)))
        c.text(0,293,c.L("按 Alt+X，直接说需求。","Press Alt+X and ask."),43,BLACK,609)


# Shots are specified in their own original lens coordinates. Every
# endpoint of the remap is inclusive. Avoid sampling the adjacent scene
# when a nonzero shutter overlaps the start or end of a hard cut.
SOURCES={
    "models":(rehearsal.REEL["connect"]+225,450),
    "macro":(rehearsal.REEL["source"],225),
    "rust":(rehearsal.REEL["coding"],675),
    "made":(rehearsal.REEL["brand"],225),
    "release":(rehearsal.REEL["github"],337)
}


def on_film(name,u):
    """Translate a source contact to fractional picture time for the dub."""
    lo,hi=REELS[name]
    return lo+u*(hi-1-lo)/(SOURCES[name][1]-1)


def local(name,index):
    lo,hi=REELS[name]
    return clamp((index-lo)/(hi-1-lo))*(SOURCES[name][1]-1)


@contextmanager
def camera_roll(c,name):
    before=c.index
    try:
        c.index=SOURCES[name][0]+round(local(name,before))
        yield local(name,c.n)
    finally:
        c.index=before


def develop(c,name):
    if name=="two":
        return endpoints(c,c.n-REEL[name])
    with camera_roll(c,name) as t:
        if name=="models":return release_scene.connect(c,t+225)
        if name=="macro":
            c.start()
            return c.layer(c.negative_frame("code",c.index-SOURCES[name][0]),960,540,1920,1080)
        if name=="rust":
            build.NATIVE=NATIVE
            return build.coding(c,t)
        if name=="made":return build.dev_heading(c,t)
        if name=="release":return release_scene.github(c,t)
    raise KeyError(name)


def verify(commit):
    # The film only re-enacts an existing regression. Compare the archived
    # source, all text actually printed and the selected mainline revision.
    test=build.proof()
    raw=subprocess.check_output(["git","show",commit+":"+test["source"]],cwd=ROOT)
    assert sha256(raw).hexdigest()==test["sha256"]
    assert raw.decode().splitlines()==build.LINES
    assert any("1 passed; 0 failed" in line for line in test["lines"])
    assert all((NATIVE/f"probe-{i:03}.rgba").stat().st_size==2048*2048*4 for i in range(40))
    for name,(start,duration) in SOURCES.items():
        lo,hi=REELS[name]
        assert local(name,lo)==0 and local(name,hi-1)==duration-1
    print(commit,test["source"],test["sha256"],test["command"],test["lines"][-1],sep="\n")


if __name__=="__main__":
    import sys
    verify(sys.argv[1] if len(sys.argv)>1 else "3a9a9f28b4441c24a39a50a0a0d0c146d3e966ef")
