"""Expose the high-density internegative and verify its per-frame receipts.

Publish only fully hashed PNGs. The writer reuses the original safe atomic
PNG commit and text manifest format. No film can fall back to a layout
study, a different language or a lower resolution photograph.
"""
from argparse import ArgumentParser
from concurrent.futures import ThreadPoolExecutor
from collections import deque
from hashlib import sha256
from pathlib import Path
import json
import time

from timeline import (CACHE, ROOT, HERE, REELS, REEL, EDITOR, NATIVE, OPTICS,
                      master_frame, film_camera, current, read)
from negative import write_frame, read_log
from studio import render
from rooms import cards, still


def samples(n):
    section=current(n)
    if section in EDITOR:
        pos=n-REEL[section]
        # A stationary native line is a 1:1 pixel mapping. It must not
        # acquire an extra interpolation/FP16 accumulation rounding step.
        if 27<=pos<85:return 1
        return 7 if pos<20 or pos>129 else 5
    if section=="open":return 5 if n<36 or n>=72 else 1
    if section=="water":
        return 11 if 319<=n<=453 or 505<n<802 else 5 if n<836 else 3
    if section=="cut":return 15 if n<1375 or n>=1555 else 9
    if section=="voice":
        # The bars and elapsed time were measured in the native renderer.
        # Do not interpolate them, or quantize fixed pixels a second time.
        return 1 if 40<=n-REEL[section]<184 else 7
    if section=="sync":return 11
    if section=="eight":return 3
    if section in ("read","desk","burst","crawl","compare"):return 11
    if section in ("stage","macro","made","models"):return 3
    if section=="wall":
        t=n-REEL["wall"]
        return 13 if t<460 else 9 if t<650 else 5 if t<840 else 1
    return 7


def receipt(lang,part):
    return CACHE/"takes"/lang/(part+".sha256")


def fingerprint(lang,part):
    """A shot includes the exact live GUI and cache generation it used.

    The plate roots themselves are stable. Stat the many gigabytes of
    linked frames and hash the manifests. Full verification reads every
    emitted PNG byte, independently of this dependency check.
    """
    lo,hi=REELS[part]
    digest=sha256(f"hands/{lang}/{part}/{lo}-{hi}".encode())
    docs=[HERE/"timeline.py",HERE/"studio.py",ROOT/"launch/camera.py",
          ROOT/"launch/paint.py",ROOT/"film/gl/full.vert",NATIVE/"labels.json"]
    docs+=list((ROOT/"launch/gl").glob("*"))
    sources=[]
    index=[]
    if part in EDITOR or part in ("open","water"):
        sources+=["paintroom","inputs","rooms"]
    if part in EDITOR:
        base=cards(part)
        docs += [base/k for k in ("keys.json","baseline.json","desktop.bgra","actions.json")]
        docs.append(still(part))
        index += list((base/f"{lang}-{part}").glob("*.rgba"))
        assert len(index)==150
    elif part=="open":
        sources+=["prism"]
        index=[CACHE/"prism/master"/f"{i:03}.png" for i in range(100)]
    elif part=="water":
        sources+=["pigment","pond","strokes","koi","atelier"]
        draw=CACHE/"drawing"
        photo=draw/(draw/"selected.txt").read_text()
        docs+=[draw/(lang+"-desk.png"),photo/"results.json",
               HERE/"pigment.frag",HERE/"pigment.vert",HERE/"washi.frag"]
        index=[photo/f"{lang}-{n}.png" for n in range(178,277)]
    elif part=="cut":
        sources+=["rushes","editdesk","conductor"]
        docs+=[HERE/"grading.frag",CACHE/"suite"/lang/"suite.json"]
        index+=list((CACHE/"suite"/lang).glob("*.png"))
        docs+=[receipt(lang,k) for k in ("open","paint","water","show")]
    elif part in ("voice","sync","eight"):
        sources+=["showtime","schedule","speaking","paintroom"]
        docs+=[ROOT/"launch/arrival.py",HERE/"voice_meter.rs",HERE/"voice_editor.rs",
               HERE/"speech-timing.ps1"]
        if part=="voice":
            base=CACHE/"voice"
            docs+=[base/k for k in ("cue.json","actions.json","desktop.png","typing.bgra",
                                     "speaking.bgra",lang+".s16le")]
            index=[base/lang/f"{i:04}.rgba" for i in range(hi-lo)]
        elif part=="eight":
            index=[OPTICS/"eight"/f"{i:04}.png" for i in range(88,338)]
        else:
            sources+=["reschedule","event","growth"]
            index=[CACHE/"iris/master"/f"{j:03}.png" for j in range(150)]
            index+=[OPTICS/"eight"/f"{j:04}.png" for j in range(62,88)]
    elif part in ("read","guide","desk","burst","stage"):
        sources+=["stagecraft","event","pavilion","growth","schedule"]
        docs+=[ROOT/"launch"/(k+".py") for k in ("arrival","sheets","relay","build")]
        docs+=[HERE/"theatre.frag"]
        docs+=[HERE/"launch-kit.json",CACHE/"guides"/(lang+".wav")]
        index=[CACHE/"iris/master"/f"{j:03}.png" for j in range(150)]
    elif part in ("run","crawl","compare","quote","two"):
        sources+=["shopping"]
        site=CACHE/(CACHE/"compare.txt").read_text()
        docs+=[site/"source.json",site/lang/"lamps.json",site/lang/"portraits.json",
               site/lang/"quotes.csv",HERE/"shop/lamps.js"]
        index+=list((site/lang).glob("*.png"))
        if part=="two":
            sources+=["developer"]
            docs.append(receipt(lang,"buy"))
            index+=list((cards("buy")/(lang+"-buy")).glob("*.rgba"))
    elif part in ("models","macro","rust","made","release"):
        sources+=["developer"]
        docs+=[ROOT/"launch"/(k+".py") for k in ("build","release_scene","test_take")]
        legacy=ROOT/".cache/launch"
        docs.append(legacy/(legacy/"source.txt").read_text().strip()/"take.json")
        if part=="rust":
            index+=list(NATIVE.glob("probe-*.rgba"))
            assert len(index)==40
        roll={"models":"duet","macro":"code","made":"glass"}.get(part)
        if roll:index+=list((OPTICS/roll).glob("*.png"))
    elif part=="wall":
        sources+=["dissolve","bank"]
        docs+=[HERE/"spectrum.frag",ROOT/"launch/finale.py",ROOT/"launch/lockup.py",
               ROOT/"film/geometry.py",ROOT/"film/gl/wall.vert",
               CACHE/"wall/master"/lang/"bank.json",CACHE/"wall"/("audit-"+lang+".json"),
               receipt(lang,"release")]
        index+=list((CACHE/"wall/master"/lang).glob("*.npy"))
        docs+=[receipt(lang,k) for k in REELS if k!="wall"]
        index+=list((OPTICS/"closing").glob("*.png"))
    else:
        raise KeyError(part)
    for f in sorted(set(docs+[HERE/(k+".py") for k in sources])):
        digest.update(str(f.relative_to(ROOT)).encode())
        digest.update(f.read_bytes())
    for f in sorted(index):
        s=f.stat()
        digest.update(f"{f.relative_to(ROOT)} {s.st_size} {s.st_mtime_ns}".encode())
    return digest.hexdigest()


def ready(lang,n,seen,verify):
    if n not in seen:return False
    f=master_frame(lang,n)
    if not f.is_file() or f.stat().st_size!=seen[n][0]:return False
    return not verify or sha256(f.read_bytes()).hexdigest()==seen[n][1]


def check(lang,part,verify=True):
    lo,hi=REELS[part]
    log=receipt(lang,part)
    seen=read_log(log,fingerprint(lang,part))
    missing=[n for n in range(lo,hi) if not ready(lang,n,seen,verify)]
    if missing:raise ValueError(f"{lang}/{part} missing {len(missing)} from {missing[0]}")
    return hi-lo


def expose(c,part,workers,replace):
    lang=c.lang
    start=time.monotonic()
    lo,hi=REELS[part]
    log=receipt(lang,part)
    log.parent.mkdir(parents=True,exist_ok=True)
    key=fingerprint(lang,part)
    seen={} if replace else read_log(log,key)
    todo=[n for n in range(lo,hi) if not ready(lang,n,seen,False)]
    if not todo:
        print(lang,part,"matched",hi-lo,flush=True)
        return
    master_frame(lang,lo).parent.mkdir(exist_ok=True,parents=True)
    if not seen:log.write_text(key+"\n",encoding="ascii")
    c.lib.empty()
    active=deque()
    with log.open("a",encoding="ascii") as out,ThreadPoolExecutor(max_workers=workers) as pool:
        def commit():
            i,n,job=active.popleft()
            size,digest=job.result()
            out.write(f"{n} {size} {digest}\n")
            if i%12==0 or i==len(todo):out.flush()
            if i%60==0 or i==len(todo):
                dt=time.monotonic()-start
                print(lang,part,n,i,"of",len(todo),round(i/dt,2),"fps",
                      round(c.lib.resident/2**20),"MiB",round(dt,1),"s",flush=True)
        for i,n in enumerate(todo,1):
            # On a sparse repair, the previous unfinished picture may
            # still be in the asynchronous writer even with a one-beat
            # monitor delay. Drain through that frame before playing it.
            if part=="cut":
                from conductor import monitor
                ref=monitor(n-lo)
                while active and active[0][1]<=ref:commit()
            rgb=render(c,n,samples(n))
            active.append((i,n,pool.submit(write_frame,master_frame(lang,n),rgb)))
            if len(active)>workers+2:commit()
        while active:commit()
    assert fingerprint(lang,part)==key,(lang,part,"sources changed during render")


def main():
    p=ArgumentParser()
    p.add_argument("lang",choices=["zh","en","both"])
    p.add_argument("parts",nargs="+",choices=[*REELS,"all"])
    p.add_argument("--verify",action="store_true")
    p.add_argument("--replace",action="store_true")
    p.add_argument("--capacity",type=int,default=1400)
    p.add_argument("--workers",type=int,default=7)
    a=p.parse_args()
    parts=list(REELS) if a.parts==["all"] else a.parts
    for lang in (["zh","en"] if a.lang=="both" else [a.lang]):
        if a.verify:
            for part in parts:print(lang,part,check(lang,part),"frames verified",flush=True)
            continue
        camera=film_camera()(lang,3840,proof=False,capacity=a.capacity)
        try:
            for part in parts:expose(camera,part,a.workers,a.replace)
        finally:
            camera.lib.empty()
            camera.ctx.release()
            del camera


if __name__=="__main__":main()
