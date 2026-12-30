"""The distant offices. Each screen runs its own miniature desktop.

These are motion-design assets. They do not read a computer or interact
with real services. Draw a few families at small size, varying the data,
artwork, color, animation phase and view independently across the crowd.
"""

import math
from pathlib import Path
import cv2
import numpy as np
from reels import CACHE, W, H, STEPS, boat, loop_file, SHOTS, rehearsal

ACCENTS = [(52, 220, 181), (250, 112, 70), (48, 139, 252), (252, 125, 171),
           (180, 141, 252), (76, 200, 247), (253, 183, 63), (57, 219, 148)]
BLACK, WHITE = (10, 15, 24), (242, 245, 250)
NUM = 48
KINDS = ("AUDIO", "TRACKS", "SIGNUPS", "BUILD", "CALENDAR", "GRADING",
         "LEDGER", "EVENT", "DATA", "INBOX", "LAYOUT", "RUNDOWN",
         "STREAM", "KEYNOTE", "ANALYSIS", "ASSETS")


def rect(a, x, y, w, h, col):
    if w > 0 and h > 0:
        cv2.rectangle(a, (int(x), int(y)), (int(x+w-1), int(y+h-1)), col, -1)


def stroke(a, p, q, c, n=1):
    cv2.line(a, tuple(map(int, p)), tuple(map(int, q)), c, n, cv2.LINE_AA)


def word(a, x, y, s, color, k=.3, n=1):
    cv2.putText(a, s, (int(x), int(y)), cv2.FONT_HERSHEY_SIMPLEX, k, color, n, cv2.LINE_AA)


def shade(a, b, f):
    return tuple(round(i+(j-i)*f) for i, j in zip(a, b))


def stamp(a, what, x, y, w, h):
    a[y:y+h, x:x+w] = cv2.resize(what, (w, h), interpolation=cv2.INTER_AREA)


def illustrated():
    """Produce several companion visuals to the finished boat poster."""
    pics = [cv2.resize(boat(), (640, 360), interpolation=cv2.INTER_AREA)]
    y, x = np.mgrid[:360, :640] / 360
    for j in range(7):
        u, v = x - .82, y - .45
        c = np.array(ACCENTS[j])
        b = np.array(ACCENTS[(j+3) % 8])
        r = np.hypot(u, v)
        glow = np.clip(1 - .85*r, 0, 1)**1.5
        hue = (.5+.5*np.cos(j+x*3+v*6))[:, :, None]
        a = (c*hue + b*(1-hue)) * glow[:, :, None]
        for i in range(5):
            d = v - .30*np.sin(u*(3+.17*i)+j+i*.31) - .09*i
            a = a * np.where(d > 0, .45, 1)[:, :, None]
            a += (np.exp(-(abs(d)*120)**1.1)[:, :, None]) * (c if i % 2 else b)
        pics.append(np.uint8(np.clip(a+9, 0, 255)))
    return pics


def window(index, frame, pictures):
    """Operate only in RGB so rendered texture bytes go straight to the GPU."""
    t = frame / STEPS
    j = index % 16
    r = np.random.default_rng(index * 871 + 1)
    a = np.empty((H, W, 3), np.uint8)
    c = ACCENTS[(index + index//16*3) % 8]
    k = ACCENTS[(index + 2 + index//8) % 8]
    dark = (j in [0, 1, 3, 5, 8, 12, 14, 15]) != (index//16 == 2)
    base, ink = (BLACK, WHITE) if dark else (WHITE, BLACK)
    low, mid, strong = (shade(base, ink, s) for s in (.09, .24, .50))
    art = pictures[0 if index in (5, 7, 10, 13, 15, 28) else (index*3+index//16) % 8]
    a[:] = base
    rect(a, 0, 0, W, 15, low)
    for i in range(3):
        cv2.circle(a, (8+8*i, 8), 2, (c, k, mid)[i], -1, cv2.LINE_AA)
    word(a, 132, 11, KINDS[j], ink, .26)
    rect(a, 286, 4, 25, 7, c)
    rect(a, 0, 15, 19, 165, low)
    for i in range(8):
        cv2.circle(a, (9, 26+i*18), 3, c if i == int(t*6) else mid, 1, cv2.LINE_AA)
    if j == 0:  # Audio meters move with the transport.
        for m in range(3):
            y = 44 + m*42
            rect(a, 25, y-20, 232, 39, shade(c, base, .72))
            for x in range(28, 254, 2):
                h = (2+12*r.random())*(.50+.45*math.sin((x+m)/13+10*t))
                stroke(a, (x, y-h), (x, y+h), c if m != 1 else k)
        stroke(a, (29+221*t, 20), (29+221*t, 152), ink, 2)
        for m in range(6):
            for l in range(int(14+7*math.sin(m+t*14))):
                rect(a, 268+m*8, 160-l*6, 6, 4, c if l < 17 else k)
    elif j in (1, 5, 12):
        for m in range(5):
            rect(a, 27, 22+m*16, 49, 12, low)
            rect(a, 29, 24+m*16, 6, 6, (mid, c, k)[m % 3])
            rect(a, 38, 26+m*16, 32, 2, strong)
        stamp(a, art, 84, 21, 152, 85)
        if j == 5:
            for i in range(3):
                for l in range(6):
                    rect(a, 246, 24+i*30+l*4, int((.48+.35*math.sin(t*5+i+l))*72), 2, (c, k, mid)[i])
        else:
            for i in range(6):
                rect(a, 246, 22+i*14, 63, 9, low)
                rect(a, 248, 24+i*14, int((.55+.4*math.sin(t*6+i))*59), 5, mid if i%2 else c)
        for y in (116, 134, 152):
            for x in range(27, 298, 48):
                if y == 116:
                    stamp(a, pictures[(x//48+index)%8], x, y, 45, 16)
                else:
                    rect(a, x, y, 45, 15, shade(k if y == 134 else c, base, .2*r.random()))
        stroke(a, (35+249*t, 111), (35+249*t, 171), (255, 249, 231), 2)
    elif j in (2, 8, 14):
        rect(a, 22, 17, 53, 163, low)
        for m in range(8):
            rect(a, 28, 31+m*15, 40, 4, c if m == 1 else mid)
        word(a, 85, 50, f"{int(1140+index*89+83*t):,}", ink, .9, 2)
        word(a, 192, 43, "+12.4 %", strong)
        for m in range(15):
            height = int((m*4+8*r.random()+6) * (.8+.2*math.sin(m+t*9)))
            rect(a, 88+m*9, 130-height, 7, height, c if m != int(15*t) else k)
        for m in range(3):
            cv2.ellipse(a, (268, 92), (31-7*m, 31-7*m), 0, -90, 180+65*math.sin(t*6+m),
                        (c, k, strong)[m], 5, cv2.LINE_AA)
        for m in range(3):
            rect(a, 87, 141+9*m, 223, 2, mid)
    elif j == 3:
        rect(a, 22, 17, 59, 163, low)
        for m in range(11):
            rect(a, 27+(m%3)*4, 29+11*m, r.integers(21, 45), 2, (c, strong, mid)[m % 3])
        for m in range(14):
            x = 102 + (m % 4)*8
            word(a, 86, 30+m*10, str(m+1), strong, .19)
            for l in range(r.integers(3, 7)):
                length = r.integers(12, 43)
                if m < 5+int(t*9):
                    rect(a, x, 27+m*10, length, 3, (c, k, strong, strong)[(m+l)%4])
                x += length+5
        rect(a, 90, 165, 210*t, 5, c)
    elif j in (4, 6, 9, 11):
        rect(a, 25, 23, 284, 15, shade(c, base, .2))
        for m in range(7):
            x = 24+41*m
            stroke(a, (x, 40), (x, 169), low)
            for n in range(7):
                y = 41+n*18
                stroke(a, (x, y+16), (x+40, y+16), low)
                if j == 4 and r.random() > .48:
                    rect(a, x+2, y+1, 38, 14, shade((c, k)[(m+n)%2], base, .4))
                if j == 6:
                    word(a, x+5, y+10, str(r.integers(50,9900)), strong, .21)
                else:
                    rect(a, x+5, y+6, r.integers(13, 29), 3, mid)
        if j in (9,11):
            rect(a, 24, 40, 43, 128, low)
            for n in range(7):
                cv2.circle(a, (43, 48+n*18), 5, ACCENTS[n], -1, cv2.LINE_AA)
        m, n = (1+int(t*9)%6), int(t*7)
        cv2.rectangle(a, (24+41*m, 40+18*n), (64+41*m, 57+18*n), c, 2)
    elif j == 15:
        for m in range(3):
            for n in range(3):
                stamp(a, pictures[(3*n+m)%8], 26+m*96, 21+n*52, 89, 46)
        m,n = int(t*9)%3, int(t*3)
        cv2.rectangle(a, (25+m*96, 20+n*52), (115+m*96, 67+n*52), c, 2)
    else:
        for m in range(4):
            stamp(a, pictures[(m+index)%8], 26, 23+38*m, 53, 30)
        stamp(a, art, 86, 31, 224, 126)
        rect(a, 86, 31, 88, 126, shade(c, BLACK, .8))
        word(a, 97, 79, "FRI", WHITE, .56, 1)
        word(a, 96, 106, "20:00", WHITE, .72, 2)
        rect(a, 97, 117, int(60*t), 3, c)
    return a


def path(i):
    return CACHE / f"desk-{i:02d}.npy"


def previews():
    """Use each real viewport once, inside the responsive preview tool.
    The side panel and transport are animation. The page is the unedited
    after-take captured with the CyberHand CLI on the local rehearsal site.
    """
    take, _ = rehearsal()
    for i, shot in enumerate(sorted((take / "after").glob("*.png"))):
        photo = cv2.imread(str(shot))[:, :, ::-1]
        height, width = photo.shape[:2]
        gain = min(229 / width, 144 / height)
        fw, fh = round(width * gain), round(height * gain)
        x, y = 197-fw//2, 96-fh//2
        light = i % 3 == 0
        base, ink = (WHITE, BLACK) if light else (BLACK, WHITE)
        low = shade(base, ink, .10)
        mid = shade(base, ink, .43)
        accent = ACCENTS[(i * 3) % 8]
        a = np.empty((H, W, 3), np.uint8)
        a[:] = low
        rect(a, 0, 0, 76, H, base)
        rect(a, 0, 0, W, 17, base)
        for n in range(3):
            cv2.circle(a, (8+8*n, 8), 2, (accent, mid, ink)[n], -1)
        word(a, 155, 12, f"WEB    {width} x {height}", ink)
        word(a, 6, 33, "DEVICES", ink, .27)
        for n, size in enumerate((1920, 1366, 820, 390)):
            rect(a, 5, 44+18*n, 65, 15, accent if size == width else low)
            word(a, 15, 55+18*n, f"{size} px", BLACK if size == width else ink, .28)
        stamp(a, photo, x, y, fw, fh)
        loop = np.repeat(a[None], STEPS, axis=0)
        for j, picture in enumerate(loop):
            rect(picture, 6, 164, round(63 * j / (STEPS-1)), 3, accent)
            for n in range(3):
                word(picture, 11, 130+12*n, ("AGENDA", "RECEIPT", "SIGNUP")[n],
                     accent if j >= n*20 else mid, .24)
        yield loop


def build():
    pics = illustrated()
    for i in range(NUM):
        if path(i).exists() and path(i).stat().st_mtime_ns > Path(__file__).stat().st_mtime_ns:
            continue
        frames = np.stack([window(i, t, pics) for t in range(STEPS)])
        tmp = path(i).with_suffix(".part.npy")
        np.save(tmp, frames)
        tmp.replace(path(i))


def book():
    """Pack the small plates once, not at every frame. 64x64 layers
    exceed the array depth on some GPUs, so the renderer uses banks."""
    pages = list(previews())
    if len(pages) != 12:
        raise RuntimeError("Expected twelve verified site captures. Re-run demo/rehearse.py --stills.")
    return [np.load(loop_file(i), mmap_mode="r") for i in range(len(SHOTS))] + pages + [
        np.load(path(i), mmap_mode="r") for i in range(NUM)]


if __name__ == "__main__":
    build()
    previews = np.stack([p[34] for p in book()])
    cv2.imwrite(str(CACHE / "offices.jpg"), previews.reshape(
        8, 8, H, W, 3).transpose(0, 2, 1, 3, 4).reshape(H*8, W*8, 3)[:, :, ::-1])
