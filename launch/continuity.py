"""One integer frame and sample clock for both language cuts.

The two prior films only supply assets and the model geometry. The concept
reel has its own clock, edit, pages, version and spoken copy. Importing a
concept scene here would bring its deprecated image sources back to the wall.
"""
from pathlib import Path
from functools import lru_cache
import json
import math
import os
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT/".cache"/"launch"
OUT = ROOT/"release"
OPTICS = CACHE/"optical"/"main"
EDITOR_REV = "ec468932d39c5e1724cdf3cef048409b2f5620f6"
NATIVE = CACHE/("native-"+EDITOR_REV[:7])
INK = Path(os.environ.get("CYBERHAND_INK", ROOT.parent/"promo-video"))
HAND = Path(os.environ.get("CYBERHAND_HAND", ROOT.parent/"promo-film"))
BASELINE = "9448ab840802534ff5a26a61abe01ff05f3d4165"
PRODUCT = "0.1.0"
REPO = "MoYeRanqianzhi/CyberHand"
URL = "github.com/"+REPO
ROLES = ("slides","film","data","web","copy","mix","light","code","check","invite")
FPS = 60
RATE = 48000
BEAT = 60/128
BAR = 4*BEAT
BARS = 88
END = BAR*BARS
FRAMES = int(END*FPS)
assert FRAMES==9900 and END*RATE==7_920_000

# All times start at the first frame of a reel. Half-frame musical
# boundaries are rounded up, keeping sound/picture separation below 9 ms.
def frame(bar):
    return math.floor(bar*BAR*FPS+.5)


STORY = {
    "brief":0, "files":5, "data":12, "team":18, "intro":22, "edit":25,
    "run":32, "review":41, "fix":46, "deliver":50, "stage":57,
    "source":59, "coding":61, "brand":67, "connect":69, "github":75,
    "wall":78, "end":88,
}
REEL = {name:frame(bar) for name,bar in STORY.items()}
EDITOR = {"lead":(frame(5)-338,338), "review":(frame(41),225),
          "fix":(frame(46)-196,196), "go":(frame(57)-131,131),
          "build":(frame(59)-142,142)}
for name, length in [("code",225),("glass",225),("eight",338)]:
    assert length == {"eight":REEL["edit"]-REEL["intro"],
                      "code":REEL["coding"]-REEL["source"],
                      "glass":REEL["connect"]-REEL["brand"]}[name]


@lru_cache(None)
def original(path):
    return subprocess.check_output(["git","show",BASELINE+":"+path],cwd=ROOT).decode("utf-8")


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def site(lang, fixed=False):
    take=(CACHE/"site.txt").read_text(encoding="utf-8").strip()
    return CACHE/take/lang/("after" if fixed else "before")


def mix(a,b,t):
    return a+(b-a)*t


def clamp(t):
    return min(1.,max(0.,t))


def ramp(t,a=0.,b=1.):
    q=clamp((t-a)/(b-a))
    return q*q*(3.-2.*q)


def ease(t,a=0.,b=1.):
    q=clamp((t-a)/(b-a))
    return q*q*q*(10+q*(-15.+6.*q))


def key(t,*points,smooth=ease):
    """Return all fields of a key using the same interpolated instant."""
    if t<=points[0][0]:
        return points[0][1:]
    for first,last in zip(points,points[1:]):
        if t<last[0]:
            u=smooth(t,first[0],last[0])
            return tuple(mix(a,b,u) for a,b in zip(first[1:],last[1:],strict=True))
    return points[-1][1:]


def arc(t,start,finish,src,dst,lift=0.):
    f=ease(t,start,finish)
    return mix(src[0],dst[0],f),mix(src[1],dst[1],f)-4*f*(1-f)*lift


def window(t,a,b,c,d):
    return ramp(t,a,b)*(1-ramp(t,c,d))


def choose(lang,zh,en):
    return zh if lang=="zh" else en


def activate_film():
    # Read-only access to the legacy geometry, letter faces, mixer primitives
    # and encoder utilities. None of the old desktop textures are loaded.
    folder=str(ROOT/"film")
    if folder not in sys.path:
        sys.path.append(folder)
