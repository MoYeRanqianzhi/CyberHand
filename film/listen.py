"""Look at the soundtrack: levels, balance and timing in numbers and one image.

    python film/listen.py zh

Prints a line for every shot and draws a spectrogram with loudness and the
cuts of the film into .cache/audio/zh.png.
"""

from pathlib import Path
import sys

import cv2
import numpy as np
import pyloudnorm
from scipy import signal
import soundfile as sf

import plan

ROOT = Path(__file__).resolve().parents[1]
BANDS = [("sub", 20, 60), ("low", 60, 200), ("body", 200, 800), ("mid", 800, 2500), ("edge", 2500, 7000), ("air", 7000, 18000)]


def loudness(x, rate, window=0.4, hop=0.1):
    """Momentary loudness every tenth of a second."""
    meter = pyloudnorm.Meter(rate, block_size=window)
    y = x.T.copy()
    for f in meter._filters.values():
        y = f.apply_filter(y)
    y = y.T
    power = (y**2).sum(1)
    n, h = int(window * rate), int(hop * rate)
    total = np.concatenate([[0], np.cumsum(power)])
    at = np.arange(0, len(x) - n, h)
    return (at + n / 2) / rate, -0.691 + 10 * np.log10(np.maximum((total[at + n] - total[at]) / n, 1e-10))


def report(path):
    x, rate = sf.read(path)
    whole = pyloudnorm.Meter(rate).integrated_loudness(x)
    peak = np.abs(signal.resample_poly(x, 4, 1, axis=0)).max()
    print(f"{path.name}: {len(x) / rate:.3f} s, {whole:.1f} LUFS, true peak {20 * np.log10(peak):.2f} dBTP")
    t, level = loudness(x, rate)
    f, when, power = signal.stft(x.T, rate, nperseg=4096, noverlap=3072)
    power = (np.abs(power) ** 2).mean(0)
    print("shot      LUFS  peak  width " + " ".join(f"{b[0]:>5s}" for b in BANDS))
    for shot, (first, size) in plan.SHOTS.items():
        a, b = first / plan.FPS, (first + size) / plan.FPS
        part = x[int(a * rate) : int(b * rate)]
        inside = (t >= a) & (t < b)
        seen = (when >= a) & (when < b)
        share = np.array([power[(f >= lo) & (f < hi)][:, seen].sum() for _, lo, hi in BANDS])
        mid, side = part.sum(1), part[:, 0] - part[:, 1]
        width = 10 * np.log10((side**2).mean() / max((mid**2).mean(), 1e-12) + 1e-12)
        mean = 10 * np.log10(np.mean(10 ** (level[inside] / 10)))
        print(f"{shot:8s} {mean:5.1f} {20 * np.log10(np.abs(part).max() + 1e-9):5.1f} {width:6.1f} " + " ".join(f"{10 * np.log10(s / share.sum() + 1e-9):5.1f}" for s in share))

    # Spectrogram on a logarithmic scale, loudness drawn over it.
    w, h = 1900, 560
    rows = np.geomspace(18000, 30, h)
    image = 10 * np.log10(power + 1e-12)
    col = np.linspace(0, image.shape[1] - 1, w).astype(int)
    row = np.clip(np.searchsorted(f, rows), 0, len(f) - 1)
    image = np.clip((image[row][:, col] + 105) / 75, 0, 1)
    image = cv2.applyColorMap((image * 255).astype(np.uint8), cv2.COLORMAP_MAGMA)
    total = len(x) / rate
    for shot, (first, _) in plan.SHOTS.items():
        px = int(first / plan.FPS / total * w)
        cv2.line(image, (px, 0), (px, h), (120, 120, 120), 1)
        cv2.putText(image, shot, (px + 4, 14), cv2.FONT_HERSHEY_SIMPLEX, 0.42, (255, 255, 255), 1, cv2.LINE_AA)
    points = np.column_stack([t / total * w, np.interp(level, [-50, -5], [h - 5, 20])]).astype(np.int32)
    cv2.polylines(image, [points], False, (140, 255, 170), 2, cv2.LINE_AA)
    cv2.imwrite(str(path.with_suffix(".png")), image)


if __name__ == "__main__":
    for lang in sys.argv[1:] or plan.LANGUAGES:
        report(ROOT / ".cache" / "audio" / f"{lang}.wav")
