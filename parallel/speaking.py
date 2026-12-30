"""Photograph CyberHand's real voice meter with an offline timing guide.

Use an independent archive so adding these two test functions can never
modify the application or an existing negative. There is no audio input
device. Speech synthesis is used locally only as a clock for the bars.
"""
from argparse import ArgumentParser
from hashlib import sha256
from pathlib import Path
from zipfile import ZipFile
import json
import os
import shutil
import subprocess

import numpy as np
from PIL import Image,ImageFilter,ImageOps
from scipy.signal import resample_poly
import soundfile as sf

from timeline import ROOT,CACHE,HERE,EDITOR_REV,OPTICS,FPS,REELS,REEL,master_frame,read
from schedule import VOICE

FOLDER=CACHE/"voice"
SCALE=5
# Widths include both native shadows. Resize the surface on Voice, not
# the pixels inside it. The adjacent quote sits outside the entire rect.
RECT={"typing":(360,802,3480,1442),"speaking":(120,802,2200,1442)}
BEGIN,SEND=24,195
FRAMES=REELS["voice"][1]-REEL["voice"]
WALL=FOLDER/"desktop.png"
CAPTURE=16000


def setup():
    FOLDER.mkdir(exist_ok=True,parents=True)
    # Put the optical eight over the voice end, giving the words a clear
    # high-key surface on the right without drawing an imitation text box.
    with Image.open(OPTICS/"eight"/"0108.png") as src:
        original=ImageOps.fit(src.convert("RGB").transpose(Image.Transpose.FLIP_LEFT_RIGHT),
                              (3840,2160),centering=(.25,.44))
    original=original.filter(ImageFilter.GaussianBlur(18))
    x=np.linspace(0,1,original.width)
    strength=.38+.57*(.5+.5*np.tanh(9*(x-.542)))
    mask=Image.fromarray(np.uint8(strength[None,:]*255)).resize(original.size)
    back=Image.composite(Image.new("RGB",original.size,"#edf4ff"),original,mask)
    back.save(WALL,compress_level=2)
    for key,rect in RECT.items():
        (FOLDER/(key+".bgra")).write_bytes(back.crop(rect).convert("RGBA").tobytes("raw","BGRA"))
    cue=dict(fps=FPS,begin=BEGIN,send=SEND,scale=SCALE,frames=FRAMES,words=VOICE,
             revision=EDITOR_REV,rects=RECT,wallpaper=sha256(WALL.read_bytes()).hexdigest())
    (FOLDER/"cue.json").write_text(json.dumps(cue,ensure_ascii=False,indent=2),encoding="utf-8")
    subprocess.run(["powershell.exe","-NoProfile","-File",str(HERE/"speech-timing.ps1")],check=True)
    for lang in VOICE:
        raw,hz=sf.read(FOLDER/(lang+".wav"),dtype="float32")
        assert raw.ndim==1
        wave=resample_poly(raw,CAPTURE,hz)
        active=np.flatnonzero(np.abs(wave)>.003)
        wave=wave[active[0]:active[-1]+1]
        # Align the same phrase to the editorial space for each language.
        # This sample reference is never auditioned or passed to the dub.
        length=(SEND-BEGIN)*CAPTURE//FPS
        a=(42-BEGIN)*CAPTURE//FPS
        b=(164-BEGIN)*CAPTURE//FPS
        pcm=np.zeros(length,dtype="<i2")
        pcm[a:b]=np.round(np.interp(np.linspace(0,len(wave)-1,b-a),np.arange(len(wave)),
                                     wave)*17900./abs(wave).max()).astype("<i2")
        (FOLDER/(lang+".s16le")).write_bytes(pcm.tobytes())
        print(lang,hz,len(raw),"guide samples",len(pcm),"meter samples",flush=True)


def shoot():
    dest=FOLDER/"source"
    zipfile=ROOT/".cache"/f"production-{EDITOR_REV}.zip"
    if not zipfile.is_file():
        subprocess.run(["git","archive","--format=zip",f"--output={zipfile}",EDITOR_REV,"--",
                        ".cargo","Cargo.toml","Cargo.lock",".agents/builtin",".agents/skills",
                        "src","crates","tests","README.md","LICENSE","docs"],cwd=ROOT,check=True)
    extra={"crates/harness/src/audio.rs":"voice_meter.rs",
           "crates/harness/src/render/tests.rs":"voice_editor.rs"}
    with ZipFile(zipfile) as archive:
        assert archive.comment.decode()==EDITOR_REV
        for name in archive.namelist():
            if name.endswith("/"):continue
            output=dest/name
            assert output.resolve().is_relative_to(dest.resolve())
            data=archive.read(name)
            if name in extra:data+=b"\n"+(HERE/extra[name]).read_bytes()
            if not output.is_file() or output.read_bytes()!=data:
                output.parent.mkdir(exist_ok=True,parents=True)
                output.write_bytes(data)
    env=dict(os.environ,CH_FILM_DIR=str(FOLDER),CARGO_TARGET_DIR=str(ROOT/".cache/cargo"))
    if os.name=="nt" and not shutil.which("perl"):
        env["PATH"]+=os.pathsep+str(Path(shutil.which("git")).parents[1]/"usr"/"bin")
    subprocess.run(["cargo","test","--locked","--offline","-j","8","-p","cyberhand-harness",
                    "--lib","render::tests::film_voice","--","--ignored","--exact","--nocapture"],
                    cwd=dest,env=env,check=True)


def negative(lang,i):
    return FOLDER/lang/f"{i:04}.rgba"


def reference(lang,i):
    key="speaking" if i>=BEGIN else "typing"
    x,y,r,b=RECT[key]
    shape=(b-y,r-x,4)
    ui=np.fromfile(negative(lang,i),np.uint8).reshape(shape)
    desktop=np.fromfile(FOLDER/(key+".bgra"),np.uint8).reshape(shape)[:,:,2::-1]
    pixels=ui[:,:,:3]+((255-ui[:,:,3:].astype(np.uint16))*desktop+127)//255
    return np.minimum(pixels,255).astype(np.uint8)


def audit(on_film=False):
    from camera import picture
    cue=read(FOLDER/"cue.json")
    assert cue["revision"]==EDITOR_REV and cue["words"]==VOICE
    assert [cue[k] for k in ("begin","send","frames","fps","scale")]==[BEGIN,SEND,FRAMES,FPS,5]
    assert cue["wallpaper"]==sha256(WALL.read_bytes()).hexdigest()
    out={}
    for lang in VOICE:
        rows=[q for q in read(FOLDER/"actions.json") if q["language"]==lang]
        assert len(rows)==FRAMES
        for i,row in enumerate(rows):
            actual=negative(lang,i)
            assert row["frame"]==i and row["size"]==[3120 if i<BEGIN else 2080,640]
            assert row["action"]==("Voice" if i<BEGIN else "Send" if i<SEND else "Stop")
            elapsed=(i-BEGIN+1)//FPS if BEGIN<=i<SEND else None
            assert row["elapsed"]==elapsed,(i,row["elapsed"],elapsed)
            assert len(row["levels"])==32 and actual.stat().st_size==np.prod(row["size"])*4
        levels=np.array([row["levels"] for row in rows])
        assert np.isfinite(levels).all() and 0<=levels.min()<=levels.max()<=1
        moving=np.count_nonzero(np.abs(np.diff(levels,axis=0)).max(axis=1)>.01)
        assert moving>=110 and levels[:42].max()==0 and levels[SEND:].max()==0
        info=out[lang]=dict(samples=FRAMES,moving=int(moving),bars=32,send=SEND,
                            size=rows[BEGIN]["size"],elapsed=rows[SEND-1]["elapsed"])
        if on_film:
            x,y,r,b=RECT["speaking"]
            checks=[]
            # Stop before the user's cursor enters the product surface.
            for i in range(40,164):
                expected=reference(lang,i)
                n=REEL["voice"]+i
                diff=np.abs(picture(master_frame(lang,n))[y:b,x:r].astype(np.int16)-expected)
                checks.append(dict(frame=n,peak=int(diff.max()),mean=float(diff.mean())))
                assert diff.max()<=1 and diff.mean()<.06,checks[-1]
            info.update(rect=RECT["speaking"],peak=max(v["peak"] for v in checks),frames=checks)
        else:
            for i in [17,36,73,129,172,202]:
                Image.fromarray(reference(lang,i)).save(FOLDER/f"{lang}-{i}.png")
        print(lang,FRAMES,"native frames,",moving,"meter changes,",info.get("peak"),flush=True)
    if on_film:
        (CACHE/"voice-registered.json").write_text(json.dumps(out,indent=2),encoding="utf-8")


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("--verify",action="store_true")
    p.add_argument("--reuse",action="store_true")
    args=p.parse_args()
    if not args.verify:
        if not args.reuse:setup()
        shoot()
    audit(args.verify)
