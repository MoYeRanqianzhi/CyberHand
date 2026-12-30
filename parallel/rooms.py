"""Photograph three more native desktop lines on the actual shot backgrounds.

The product shaders depend on what is underneath them. Re-run the frozen
native test fixture per set rather than tinting a window once captured
over a cold desktop. All readback plates remain independently auditable.
"""
from contextlib import contextmanager
import json
from hashlib import sha256
import os
from pathlib import Path
import shutil
import subprocess

from PIL import Image, ImageFilter, ImageEnhance

from timeline import CACHE, OPTICS, EDITOR_REV, EDITOR, NATIVE, ROOT, read
from inputs import rig, cues

ROOMS = CACHE/"rooms"


def still(name):
    return ROOMS/(name+".png") if name!="paint" else ROOT/".cache/optics/desk-print.png"


def cards(name):
    return ROOMS/(name+"-"+EDITOR_REV[:7]) if name!="paint" else NATIVE


def art():
    ROOMS.mkdir(exist_ok=True,parents=True)
    for name,roll,i,soft,tint in [
        ("show","eight",31,8,.405),("build","code",118,21,.40)
    ]:
        with Image.open(OPTICS/roll/f"{i:04}.png") as film:
            im=film.convert("RGB")
            if name=="show":
                # Let a horizontal highlight touch the middle of the glass.
                im=im.transpose(Image.Transpose.FLIP_LEFT_RIGHT)
            im=im.filter(ImageFilter.GaussianBlur(soft))
            sleeve=Image.new("RGB",im.size,"#f0f6ff")
            Image.blend(im,sleeve,tint).save(still(name),compress_level=2)


def shoot(name):
    base=still(name)
    dest=cards(name)
    dest.mkdir(exist_ok=True,parents=True)
    with Image.open(base) as set_photo:
        assert set_photo.size==(3840,2160)
        plate=set_photo.convert("RGBA").crop((360,802,3480,1442))
        (dest/"desktop.bgra").write_bytes(plate.tobytes("raw","BGRA"))
    keys=[k for k in cues() if k["name"].endswith("-"+name)]
    assert len(keys)==2
    (dest/"keys.json").write_text(json.dumps(keys,ensure_ascii=False,indent=2),encoding="utf-8")
    (dest/"baseline.json").write_text(json.dumps(dict(revision=EDITOR_REV,scale=5,
                rect=[360,802,3480,1442],negative=sha256(base.read_bytes()).hexdigest())))
    # inputs.py creates the fixture in the isolated archive. All three
    # additional runs use the same test binary, shaders and UI controls.
    manifest=rig.native.SOURCE/rig.native.HOOK
    assert manifest.read_bytes().endswith((ROOT/"launch/native_editor.rs").read_bytes())
    env=dict(os.environ,CH_FILM_DIR=str(dest),CARGO_TARGET_DIR=str(rig.native.CACHE/"cargo"))
    if os.name=="nt" and not shutil.which("perl"):
        env["PATH"]+=os.pathsep+str(Path(shutil.which("git")).parents[1]/"usr"/"bin")
    subprocess.run(["cargo","test","--offline","--locked","-j","8","-p","cyberhand-harness",
                  "--lib","render::tests::film_editor","--","--exact","--ignored","--nocapture"],
                   cwd=rig.native.SOURCE,env=env,check=True)
    for take,log in zip(keys,read(dest/"actions.json"),strict=True):
        assert log["shot"]==take["name"]
        assert [a[1] for a in log["actions"]]==["Voice","Send","Stop"]
        assert log["cards"]==int(name=="show")
        assert log["light_frames"]==69*int(name!="buy")
        assert all((dest/take["name"]/f"{i:04}.rgba").stat().st_size==3120*640*4
                   for i in range(EDITOR[name][1]))


@contextmanager
def wallpaper(c,name):
    # Single camera per process. Limit the changed source location to the
    # actual editor call. All cursor labels still come from the common rig.
    import camera
    saved=c.desk,camera.NATIVE
    try:
        c.desk=c.lib.get(still(name))
        camera.NATIVE=cards(name)
        yield
    finally:
        c.desk,camera.NATIVE=saved


if __name__=="__main__":
    art()
    for k in ["show","build","buy"]:
        shoot(k)
