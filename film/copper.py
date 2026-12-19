"""Photolithography plates for the processor macro. Channels describe
material coverage. All colour and illumination come from the moving lens.
"""

from pathlib import Path

import cv2
import numpy as np
from PIL import Image, ImageDraw, ImageFont

ART = Path(__file__).resolve().parents[1] / ".cache" / "art"
ART.mkdir(parents=True, exist_ok=True)
N = 4096

# AVX2 experiment ecd7d01, crates/computer-use/src/desktop/capture/encode.rs
# lines 47–59. Preserve the registers, immediate offsets and Rust operands.
INSTRUCTIONS = [
    "vmovdqu ymm0, [{x}]",
    "vmovdqu ymm1, [{x} + 32]",
    "vmovdqu ymm2, [{x} + 64]",
    "vmovdqu ymm3, [{x} + 96]",
    "vpcmpeqd ymm0, ymm0, [{y}]",
    "vpcmpeqd ymm1, ymm1, [{y} + 32]",
    "vpcmpeqd ymm2, ymm2, [{y} + 64]",
    "vpcmpeqd ymm3, ymm3, [{y} + 96]",
    "vpand ymm0, ymm0, ymm1",
    "vpand ymm2, ymm2, ymm3",
    "vpand ymm0, ymm0, ymm2",
    "vpmovmskb {mask:e}, ymm0",
]


def source():
    image = Image.new("RGB", (N, N))
    d = ImageDraw.Draw(image)
    main = ImageFont.truetype("consola.ttf", 166)
    title = ImageFont.truetype("consolab.ttf", 166)
    stripe = ImageFont.truetype("consola.ttf", 66)
    d.text((294, 365), "std::arch::asm!(", anchor="lm", fill=(0, 0, 255), font=main)
    for j, line in enumerate(INSTRUCTIONS):
        name, operands = line.split(" ", 1)
        y = 633 + j * 245
        d.text((300, y), name, fill=(255, 0, 0), font=title, anchor="lm")
        d.text((1298, y), operands, fill=(0, 255, 0), font=main, anchor="lm")
    d.text(
        (296, 3570),
        "options(pure, readonly, nostack, preserves_flags)",
        fill=(0, 0, 240),
        anchor="lm",
        font=ImageFont.truetype("consola.ttf", 111),
    )
    d.text((300, 3805), ");", fill=(0, 0, 255), anchor="lm", font=title)
    d.text((3790, 3800), "AVX2   /   256", anchor="rm", fill=(0, 255, 0), font=stripe)
    # The alpha channel is signed distance to the bevel of the lettering.
    # A narrow groove and lifted metal lip stay sharp in a raking light.
    plane = np.array(image)
    mask = np.uint8(plane.max(axis=2) > 80)
    sd = cv2.distanceTransform(mask, cv2.DIST_L2, 5) - cv2.distanceTransform(1 - mask, cv2.DIST_L2, 5)
    Image.fromarray(np.dstack([plane, np.clip(128 + sd * 11, 0, 255).astype(np.uint8)])).save(
        ART / "assembly.png", compress_level=2
    )


def routing():
    # The board is ten world units wide, with four fan-outs from the
    # central die. Each bus uses 45-degree mitres at the impedance bends.
    rng = np.random.default_rng(941)
    silk = np.zeros((N, N, 3), np.uint8)
    s = N / 10.0

    def xy(x, y):
        return round(N / 2 + s * x), round(N / 2 + s * y)

    for k in range(4):
        for i in range(-45, 46):
            y = i * 0.024
            spread = 0.55 + abs(i) * 0.006
            turn = 1.76 + abs(i) * 0.009 + rng.uniform(-0.055, 0.055)
            eps = (i // 9) * 0.08
            lane = 1 if i > 0 else -1
            jump = spread * lane + eps
            x1 = turn + jump * lane
            x2 = rng.uniform(x1 + 0.15, 4.6)
            dx = rng.uniform(0.07, 0.54)
            pts = [
                (1.06, y),
                (turn, y),
                (x1, y + jump),
                (x2, y + jump),
                (x2 + dx, y + jump + lane * dx),
            ]
            pads = [0, 4]
            bright = int(rng.integers(80, 250))
            tone = (bright, 0, 0) if i % 4 else (128, 68, 12)
            w = int(rng.integers(2, 5))
            cv2.polylines(silk, [np.int32([xy(*p) for p in pts])], False, tone, w, cv2.LINE_AA)
            if i % 3 != 1:
                for j in pads:
                    x, y0 = xy(*pts[j])
                    cv2.circle(silk, (x, y0), w + 2, (212, 194, 61), -1, cv2.LINE_AA)
                    cv2.circle(silk, (x, y0), 2, (10, 8, 1), -1, cv2.LINE_AA)
            for j in range(4):
                if rng.random() < 0.5:
                    continue
                a, b = map(np.array, [pts[j], pts[j + 1]])
                d = b - a
                a += d * rng.uniform(0.1, 0.72)
                b = a + d * rng.uniform(0.08, 0.23)
                cv2.line(silk, xy(*a), xy(*b), (226, 114, 245), w, cv2.LINE_AA)
        # Irregular arrays of rectangular solder pads leave an air gap
        # beside the bus. Fine silkscreen marks pick up the gold scan.
        for ix in range(7):
            for iy in range(12):
                y = 1.15 + 0.077 * iy
                x = 1.21 + ix * 0.111
                if x > y + 0.09 or rng.random() < 0.29:
                    continue
                cv2.rectangle(silk, xy(x, y), xy(x + 0.063, y + 0.043), (21, 161, 155), -1)
                cv2.rectangle(
                    silk, xy(x + 0.007, y + 0.005), xy(x + 0.056, y + 0.038), (37, 40, 12), -1
                )
        silk = cv2.rotate(silk, cv2.ROTATE_90_CLOCKWISE)
    Image.fromarray(silk).save(ART / "routing.png", compress_level=2)


def negatives():
    # A pair of leaves on the rotary compare table carries the same
    # exposure. Insets give the film perforations room to clear the image.
    from media import CLIPS, filename

    sheet = Image.new("RGB", (6 * 512, 4 * 288))
    frames = CLIPS[0] + CLIPS[1] + CLIPS[2][1::2] + [1433, 1487, 912]
    for i, idx in enumerate(frames):
        with Image.open(filename(idx)) as pic:
            sheet.paste(pic.resize((512, 288), Image.Resampling.LANCZOS), (i % 6 * 512, i // 6 * 288))
    sheet.save(ART / "negatives.png", compress_level=2)


if __name__ == "__main__":
    source()
    routing()
    negatives()
