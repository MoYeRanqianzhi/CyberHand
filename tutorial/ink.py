"""Human-paced motion for the glass teaching pointer and live ink.

A mark is an ordered set of wrist movements, not a clipped ellipse. The
radius and speed respond to direction, pressure and turn angle. The timing
map and width envelope are deterministic, so reversing a cut or requesting
an isolated frame cannot introduce the vibration of per-frame random noise.
"""
from contextvars import ContextVar
from functools import lru_cache
from math import pi, sin, cos
import numpy as np
from scipy.interpolate import CubicSpline
import skia as sk

from art import BLUE, PAPER, R, box, clamp, ease, grad, lerp, paint, pointer, step


# The sound edit samples live camera cues on a null canvas. The sample
# rate is for discovering visible gestures only. A contact time is obtained
# from the animation's own offset, never quantized to the probe interval.
# Context-local collection cannot leak into previews or subsequent renders.
_record = ContextVar("ink_record", default=None)


def timings(cue, draw):
    page = sk.MakeNullCanvas()
    contacts = {}
    for t in np.arange(.0, cue.duration, .26):
        token = _record.set((float(t), contacts))
        try:
            draw(page, cue.at(float(t)))
        finally:
            _record.reset(token)
    return [value for key, value in sorted(contacts.items()) if 0 <= key[0] < cue.duration]


def note(name, offset, duration, x, y):
    current = _record.get()
    if not current or not -.71 <= offset <= duration:
        return
    clock, entries = current
    onset = round(clock - offset, 5)
    key = (onset, name)
    if key not in entries or abs(offset) < entries[key][-1]:
        entries[key] = (name, onset, duration, x, y, abs(offset))


def click(c, x, y, t):
    """Give the instant of contact one small, expanding chromatic rim."""
    note("tap", t, .12, x, y)
    if 0. <= t < .55:
        k = t / .55
        r = 9 + 36 * (1 - (1-k)**2)
        c.drawCircle(x, y, r, paint(0x2574ef, .11*(1-k)))
        c.drawCircle(x, y, r, paint(PAPER, .95*(1-k), 3.1))
        c.drawCircle(x, y, r-1, paint(0x2e83fa, .92*(1-k), 1.5))


def travel(start, end, portion, arc=0.):
    # Two thirds of the horizontal motion happen just before the last
    # vertical adjustment, as with a trackpad or a mouse on a loose wrist.
    v = ease(portion)
    dx, dy = end[0]-start[0], end[1]-start[1]
    return (start[0]+v*dx + .032*dy*sin(pi*v),
            start[1]+dy*ease(.85*portion+.15*portion**2) + arc*sin(pi*v))


def gesture(name, x, y, w, h, variant):
    """Control points carry x, y and *relative* nib pressure. The open lip
    and asymmetric overshoot at the top make each return stroke legible."""
    f = variant % 5
    jitter = [2.1, -2.2, 1., -.5, 2.6][f]
    if name == "ring":
        tilt = (.062, -.043, .047, .069, -.025)[f] * min(abs(w), 2.85*abs(h))
        return [[(x+w*u + (v-.5)*jitter, y+h*v + q*jitter - (u-.48)*tilt, p)
                 for u,v,q,p in [
            (.69-.04*f,.03,.05,.30),(.41,.0,1.,.90),(.14,.095,.2,1.06),
            (.009,.422,.08,1.18),(.052,.78,-.2,1.24),(.244,.972,.12,.94),
            (.578,1.014,-1.,.68),(.876,.90,-.09,.89),(1.005,.52,.15,1.1),
            (.935,.162,-.2,.85),(.678,-.024,.63,.72),(.392,-.054,.32,.06)]]]
    if name == "line":
        return [[(x+w*u, y+h*v+jitter*q, p) for u,v,q,p in [
            (0,.51,-.45,.34),(.036,.33,.12,1.05),(.184,.13,.51,1.12),
            (.44,.08,-.85,.76),(.74,.15,-.68,.91),(.946,.33,.32,.72),
            (1.028,.52,1.18,.04)]]]
    if name == "swoop":
        return [[(x+w*u,y+h*v+q*jitter,p) for u,v,q,p in [
            (.01,.63,.1,.16),(.14,.27,.4,.92),(.53,.02,-.4,.88),
            (.99,.05,.28,.99),(.84,.22,.64,.62),(.48,.48,.35,.54),
            (.26,.81,-.18,.95),(.72,.77,-.5,.76),(1.07,.95,.1,.03)]]]
    if name == "check":
        return [[(x,y+.51*h,.25),(x+.075*w,y+.57*h,1.16),
                 (x+.19*w,y+.81*h,1.08),(x+.31*w,y+.997*h,1.18),
                 (x+.47*w,y+.69*h,.88),(x+.77*w,y+.235*h,.97),
                 (x+1.03*w,y-.028*h+jitter,.055)]]
    if name == "arrow":
        return [[(x,y,.22),(x+w*.11,y+h*.23,1.01),(x+w*.37,y+h*.66+.4*jitter,.88),
                 (x+w*.62,y+h*.885,1.1),(x+w*.94,y+h*1.01,.56)],
                [(x+.803*w,y+h-21,.25),(x+.964*w,y+h-3,.96),(x+1.007*w,y+h+.4,1.12),
                 (x+.954*w,y+h+5,.86),(x+.818*w,y+h+19,.05)]]
    # Handwritten numerals are strokes as well. Each join has its own lift.
    if name == "one":
        return [[(x+.17*w,y+.33*h,.22),(x+.52*w,y+.1*h,1.),(x+.65*w,y,.92),
                 (x+.57*w,y+.34*h,.98),(x+.48*w,y+.84*h,1.2),(x+.44*w,y+h,.24)]]
    if name == "two":
        return [[(x,y+.28*h,.23),(x+w*.26,y+.07*h,1.),(x+.8*w,y,.89),
                 (x+.94*w,y+.19*h,.96),(x+.48*w,y+.61*h,.8),(x-.05*w,y+.985*h,1.08),
                 (x+.47*w,y+.91*h,.93),(x+1.1*w,y+.88*h,.08)]]
    if name == "three":
        return [[(x,y+h*.17,.14),(x+w*.25,y+.04*h,.99),(x+w*.91,y+h*.02,.86),
                 (x+w*.55,y+h*.29,.88),(x+w*.24,y+h*.44,.75),(x+w*.81,y+h*.45,.95),
                 (x+w*.89,y+h*.73,1.07),(x+.37*w,y+h,1.06),(x-.14*w,y+.86*h,.12)]]
    raise KeyError(name)


@lru_cache(320)
def stroke_data(name, w, h, variant):
    return interpolate(gesture(name, 0., 0., w, h, variant), variant)


@lru_cache(2)
def handwriting(chinese):
    """Use the same pressure model for the marginal note and the circle."""
    if chinese:
        lines = [
            [(23,1),(31,5),(35,12)], [(10,23),(6,34),(2,40)],
            [(21,22),(21,44),(30,54),(48,54),(58,45),(58,35)],
            [(53,5),(48,17),(32,36),(11,52),(1,57)],[(52,19),(63,26),(68,36)],
            [(73,25),(83,24),(95,21)],[(86,7),(85,35),(84,46)],
            [(72,49),(85,44),(98,38)],[(98,12),(111,11),(136,8)],
            [(115,1),(115,8),(112,18)],[(102,21),(103,35),(102,48)],
            [(103,20),(118,17),(131,17),(130,27),(129,43)],
            [(106,27),(114,26),(126,24)],[(105,34),(114,33),(126,32)],
            [(104,41),(117,40),(128,38)],[(94,50),(110,47),(140,45)],
            [(111,51),(103,56),(90,61)],[(122,49),(133,54),(139,60)]
        ]
    else:
        lines = [
            [(46,13),(43,5),(27,6),(11,22),(4,45),(13,54),(35,51),(49,35),
             (51,28),(37,29),(26,32)], [(47,32),(43,41),(43,51),(48,54)],
            [(81,28),(74,22),(63,27),(56,45),(62,51),(77,45),(82,28),(77,23),
             (82,31),(93,32)], [(116,4),(109,20),(104,38)],[(102,49),(102,52),(101,55)]
        ]
    return interpolate([[(x,y,.32 if j==0 else .1 if j==len(line)-1 else 1.01)
                         for j,(x,y) in enumerate(line)] for line in lines], 3)


def interpolate(lines, variant):
    result = []
    for line in lines:
        knots = np.array(line)
        # Centripetal parameterization suppresses loops at sharp corners.
        chord = np.linalg.norm(np.diff(knots[:,:2], axis=0), axis=1)
        clock = np.r_[0., np.cumsum(chord**.63)]
        cs = CubicSpline(clock, knots, bc_type="natural")
        points = cs(np.linspace(0, clock[-1], max(48, min(340, round(chord.sum()/2.4)))))
        xy = points[:,:2]
        vector = np.gradient(xy, axis=0)
        direction = np.unwrap(np.arctan2(vector[:,1], vector[:,0]))
        base = np.linalg.norm(vector, axis=1)
        bend = np.minimum(.9, np.abs(np.gradient(direction))*5.2)
        n = len(base)
        t = np.linspace(0., 1., n)
        # Slow approaching a corner and add a small, correlated pressure
        # response. Random jitter here would make a still mark crawl.
        movement = base**.87 * (1. + 1.22*bend + .11*np.cos(t*13.5+variant))
        u = np.r_[0., np.cumsum(movement[1:])]
        u /= u[-1]
        norm = np.stack([-np.sin(direction), np.cos(direction)], 1)
        xy += norm * (.28*np.sin(t*25.+variant) + .11*np.cos(t*58.3+variant))[:,None]
        nib = np.clip(points[:,2] * (1.+.12*np.cos(direction+.3)+.08*np.sin(t*27+1.)),.025,1.45)
        result.append((xy, norm*nib[:,None], u, u[-1]*movement.sum()**.85))
    return result


def stroke(c, path, t, size, sec, opacity, box_w, box_h):
    xy, nib, u, _ = path
    n = min(len(u), max(2, int(np.searchsorted(u, t))+1))
    alpha = clamp((t-u[n-2]) / (u[n-1]-u[n-2]))
    def partial(arr):
        a = arr[:n].copy()
        a[-1] = a[-2] + alpha*(a[-1]-a[-2])
        return a
    spine = partial(xy)
    delta = partial(nib) * (size/2.)
    shape = sk.Path()
    shape.addPoly([tuple(p) for p in np.concatenate((spine+delta, (spine-delta)[::-1]))], True)
    end = tuple(spine[-1])
    # Two levels of scattering and a reflective ridge. The narrow ridge
    # travels down the surface, never past the ink that has been laid.
    band = max(50., abs(box_w)*.54)
    dx = .35*band*sin(sec*1.74+.2)
    tint = grad((dx,0.),(dx+band*1.83,box_h*.64),
                [0x4151de,0x155fee,0x00a3dc,0x1853d9,0x854eef,0xac44c5])
    c.drawPath(shape, paint(0x2947c1,.44*opacity,stroke=2.5,blur=4.))
    c.drawPath(shape, paint(0xc1faff,.95*opacity,stroke=2.25))
    c.drawPath(shape, paint(PAPER,opacity,shader=tint))
    ridge = sk.Path()
    ridge.addPoly([tuple(p) for p in (spine+delta*.38)], False)
    flare = .5+.55*sin(2.24*sec)
    offset = lerp(-.15,1.,flare)*box_w
    shader = grad((offset-band*.51,0.), (offset+band*.51,.24*box_h),
                  [(PAPER,.05),(0x91faff,.27),(PAPER,1.),(0x7ce6ff,.34),(PAPER,.05)])
    c.drawPath(ridge, paint(PAPER,.98*opacity,stroke=max(.72,size*.175),shader=shader))
    return end


def mark(c, name, rect, progress, sec, variant=0, size=5., opacity=1.):
    """Draw only the elapsed part, returning the pen tip for the pointer."""
    x,y,w,h = rect
    parts = stroke_data(name, round(w,2),round(h,2),variant)
    total = sum(a[-1] for a in parts) + (len(parts)-1)*6.
    pos = clamp(progress)*total
    c.save()
    c.translate(x,y)
    tip = parts[0][0][0]
    for part in parts:
        if pos <= 0.:
            break
        point = clamp(pos/part[-1])
        if opacity > 0.001:
            tip = stroke(c, part, point, size, sec, opacity, w, h)
        pos -= part[-1]+6.
    c.restore()
    return (x+tip[0],y+tip[1])


def guide(c, kind, rect, sec, start=.35, duration=1.05, variant=0, tip=True,
          opacity=1., size=5.6, cursor=1.75, incoming=None, lift=1.):
    """Bring the pointer in along a separate arc, track the nib, then lift."""
    if opacity > .33 and tip:
        note("ink", sec-start, duration, rect[0]+.5*rect[2], rect[1]+.5*rect[3])
    fraction = step(start,start+duration,sec)
    pos = mark(c,kind,rect,fraction,sec,variant,size,opacity)
    if not tip:
        return pos
    x,y = pos
    if sec < start:
        x,y = travel(incoming or (x+90,y+108),pos,clamp((sec-start+.63)/.63),-26.)
    elif sec > start+duration:
        x,y = travel(pos,(x+33,y+40),clamp((sec-start-duration)/.52),-5.)
    a = step(start-.66,start-.27,sec)
    if lift:
        a *= 1.-step(start+duration+lift,start+duration+lift+.48,sec)
    pointer(c,x,y,sec,cursor,.91 if 0<fraction<1 else 0,opacity*a)
    return pos
