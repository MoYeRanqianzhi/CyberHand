"""The same glass arrow at the scale of a screen and of a city.

X grows to the right and Y down as in the pointer painter. One screen
measures 1 x 9/16 in stage units. Our pullback changes the camera's
distance, not the size or position of a pre-composited wall.
"""
import math
import numpy as np
from scipy.interpolate import PchipInterpolator

from reels import BAR

PITCH = (1.098, .653)
SCALE = 6.18
CENTER = (1.925704, .12859)
HEIGHT = 23.742
# The initial hero monitor is near the central facet. Camera tilt and
# strips of light slowly level out to give a legible front elevation.
DURATION = BAR*10


def ramp(t, a, b):
    x = min(max((t-a)/(b-a), 0), 1)
    return x*x*(3-2*x)


def ease(t, a, b):
    x = min(max((t-a)/(b-a), 0), 1)
    return x*x*x*(x*(6*x-15)+10)


def distance(x, y):
    """Signed distance to the dimensions in harness/src/pointer.rs."""
    u = abs(.8660254*x - .5*y)
    v = .5*x + .8660254*y
    def segment(ax, ay, bx, by):
        dx, dy = bx-ax, by-ay
        t = np.clip(((u-ax)*dx+(v-ay)*dy)/(dx*dx+dy*dy), 0, 1)
        return np.hypot(u-ax-t*dx, v-ay-t*dy)
    d = np.minimum.reduce((segment(0, -12, 8.2, 5.5), segment(8.2, 5.5, 1.9, 3.25),
                           segment(1.9, 3.25, 1.9, 11.2), segment(1.9, 11.2, 0, 11.2)))
    head = ((v+12)*8.2 >= u*17.5) & ((v-3.25)*6.3 <= np.maximum(u-1.9, 0)*2.25)
    stem = (u <= 1.9) & (v >= 3.25) & (v <= 11.2)
    return np.where(head | stem, -d, d)-1.35


def screens():
    """One instance for each screen. Near neighbours are art-directed.
    A partial displacement normal to the wall lets the moving camera
    pass between small banks of work without changing the silhouette.
    """
    rng = np.random.default_rng(920)
    iy, ix = np.mgrid[-132:133, -62:86]
    x, y = ix * PITCH[0], iy * PITCH[1]
    d = distance(x/SCALE, y/SCALE)
    keep = d < -.002
    x, y, d, ix, iy = [a[keep] for a in (x,y,d,ix,iy)]
    n = len(x)
    r = np.hypot(x,y)
    # The centre nine are dedicated to the distinct roles seen earlier.
    # Moving source clips with baked-in headings stay deep in the crowd.
    # Never include a half-finished painting, an old promotional title
    # or another release's event time, even on a thumbnail. Only the
    # timeline insert and the non-verbal footage may appear in the crowd.
    shots = np.array(list(range(16)) + list(range(16,64))*3)
    which = rng.choice(shots, n)
    special = np.array([[30,52,47,19,29,24,57], [58,31,16,13,42,35,28],
                        [39,25,22,64,21,18,51], [32,17,26,48,20,0,60],
                        [40,43,53,34,45,59,49]])
    core = (abs(ix)<=3) & (abs(iy)<=2)
    which[core] = special[iy[core]+2, ix[core]+3]
    jitter = rng.uniform(-1,1,n)
    # The motion slowly resolves as the title comes into focus. Close
    # panels start in gently offset planes so their sliding shadows read.
    z = (.34*np.sin(x*1.72+y*.58)+.20*np.sin(y*1.8-x*.7)+.38*jitter)
    z *= np.minimum(.45*r, 1.0)
    seed = rng.random(n)
    return np.column_stack((x,y,z,d,which,seed,r,rng.random(n))).astype('f4')


# Screen widths visible across the frame. Key in log space so the viewer
# experiences a smooth rate of retreat through four orders of area.
_clock = [0, .65, 1.86, 3.65, 5.7, 7.6, 8.65, 9.6, 10.5, 11.25, 12.8, 14.7]
_span = PchipInterpolator(_clock, np.log([.993,1.065,2.95,6.42,15.2,39,79,157,265,333,360,375]))


def optics(t):
    span = float(np.exp(_span(min(max(t,0),_clock[-1]))))
    # The final glass occupies the *same* angular footprint as the
    # screen formation. Only after the last tile fuses may it shrink.
    scale = SCALE / (span * 9/16)
    yaw = .29*ramp(t, .4, 2.65) - .47*ramp(t, 2.65, 6.35) + .18*ramp(t, 6.35, 10.82)
    pitch = -.212*ramp(t, .27, 3.7)+.29*ramp(t, 3.7, 7.15)-.078*ramp(t, 7.15, 10.62)
    roll = -.114*ramp(t,.2,2.5)+.189*ramp(t,2.5,6.5)-.075*ramp(t,6.5,10.93)
    shift = ramp(t, 6.6, 10.5)
    aim = (SCALE*CENTER[0]*shift + .7*math.sin(.88*t)*ramp(t,.3,2.5)*(1-shift),
           SCALE*CENTER[1]*shift + .38*math.sin(1.3*t)*ramp(t,.3,2.5)*(1-shift))
    return span, (yaw,pitch,roll), aim, scale
