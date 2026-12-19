"""Rebuild the five negative rolls, then print the film and its cover.

The order follows the dependency of the edit monitor on the footage it
shows. Media in the source checkout are sufficient. Exporting the original
Rust overlays is a separate operation only needed for new UI artwork.
"""

import argparse
from fractions import Fraction
from pathlib import Path
import subprocess
import sys

import av
from PIL import ImageCms
from scipy.io import wavfile

ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT / ".cache"
CUTS = [0, 792, 1488, 2136, 2784, 3600]
PROJECT = "CyberHand · 一笔山河"


def python(file, *args):
    subprocess.run([sys.executable, str(ROOT / "film" / file), *map(str, args)], cwd=ROOT, check=True)


def negative(i):
    path = CACHE / f"part{i}.mov"
    python(
        "render.py",
        "-w",
        3840,
        "--samples",
        4,
        "--movie",
        path,
        "--range",
        CUTS[i - 1] / 60,
        CUTS[i] / 60,
    )


def build():
    if any(CACHE.glob("part[1-5].mov")):
        raise FileExistsError("Move prior .cache/part*.mov rolls aside before a fresh build.")
    # The movement of the pen is also the score for the brush sounds.
    # Bake the contour before mixing and use the stems in the timeline.
    python("landscape.py", "-s", 3)
    python("details.py", 3)
    python("ink.py")
    python("score.py")
    python("sound.py")
    for n in [1, 2, 5]:
        negative(n)
    python("media.py", 1, 2, 5)
    python("copper.py")
    negative(4)
    python("media.py", 4)
    # Make a first pass through the monitor with the other reels, then
    # put its own frames on its thumbnail strip for the final pass.
    python("desk.py")
    python("media.py", "edit")
    python("desk.py", "--nested")
    negative(3)


def cover(path):
    """Print the resolved end title from the original 4:4:4 master."""
    path.parent.mkdir(exist_ok=True, parents=True)
    with av.open(str(CACHE / "part5.mov")) as movie:
        stream = movie.streams.video[0]
        at = round(57.42 * 60) - CUTS[4]
        stamp = Fraction(at, 60) / stream.time_base
        movie.seek(int(stamp), stream=stream)
        frame = next(movie.decode(stream))
        if frame.pts != stamp:
            raise ValueError("Could not locate the cover exposure")
        image = frame.reformat(format="rgb24", src_colorspace="ITU709").to_image()
    profile = ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes()
    with path.open("xb") as dest:
        image.save(dest, "JPEG", quality=96, subsampling=0, icc_profile=profile, optimize=True)


def rolls():
    names = []
    for i in range(1, 6):
        path = CACHE / f"part{i}.mov"
        with av.open(str(path)) as f:
            v = f.streams.video[0]
            actual = (v.frames, v.average_rate, v.width, v.height, v.codec_context.name)
            spec = (CUTS[i] - CUTS[i - 1], Fraction(60), 3840, 2160, "prores")
            if actual != spec:
                raise ValueError(f"{path.name} {actual}, expected {spec}")
        names.append("file '" + path.name + "'")
    rate, pcm = wavfile.read(CACHE / "mix.wav", mmap=True)
    if rate != 48000 or pcm.shape != (2880000, 2):
        raise ValueError("Expected a one-minute stereo mix at 48 kHz.")
    (CACHE / "rolls.ffconcat").write_text("ffconcat version 1.0\n" + "\n".join(names) + "\n", "ascii")


def print_film(size, output):
    rolls()
    out = Path(output).resolve()
    out.parent.mkdir(exist_ok=True, parents=True)
    # Source ProRes stores limited-range YUV. Specify the matrix on both
    # sides to avoid heuristics in applications that ignore MOV colour tags.
    grade = (
        f"zscale=w={size*16//9}:h={size}:filter=lanczos:dither=error_diffusion:"
        "matrixin=709:matrix=709:rangein=limited:range=limited:transferin=709:"
        "transfer=709:primariesin=709:primaries=709,format=yuv420p"
    )
    large = size == 2160
    cmd = [
        "ffmpeg",
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-stats",
        "-stats_period",
        "10",
        "-n",
        "-threads",
        "4",
        "-f",
        "concat",
        "-safe",
        "1",
        "-i",
        str(CACHE / "rolls.ffconcat"),
        "-i",
        str(CACHE / "mix.wav"),
        "-map",
        "0:v:0",
        "-map",
        "1:a:0",
        "-map_metadata",
        "-1",
        "-filter_threads",
        "4",
        "-vf",
        grade,
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-colorspace",
        "bt709",
        "-color_range",
        "tv",
        "-c:v",
        "libx264",
        "-profile:v",
        "high",
        "-preset",
        "medium" if large else "slow",
        "-g",
        "120",
        "-threads:v",
        "12",
        "-crf",
        "14.5" if large else "16",
        "-x264-params",
        "aq-mode=3:aq-strength=0.82",
        "-c:a",
        "aac",
        "-b:a",
        "320k",
        "-ar",
        "48000",
        "-metadata",
        f"title={PROJECT}",
        "-metadata:s:a:0",
        "language=zho",
        "-movflags",
        "+faststart",
        str(out),
    ]
    subprocess.run(cmd, cwd=ROOT, check=True)
    print(f"{out.name}   {out.stat().st_size/1e6:.1f} MB", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=["build", "hd", "uhd", "cover"])
    parser.add_argument("output", type=Path, nargs="?")
    args = parser.parse_args()
    CACHE.mkdir(exist_ok=True)
    if args.mode == "build":
        if args.output:
            parser.error("build writes the five masters into .cache and takes no output path")
        build()
    elif args.mode == "cover":
        cover(args.output or CACHE / "Cover.jpg")
    else:
        hd = args.mode == "hd"
        dest = args.output or CACHE / ("CyberHand.mp4" if hd else "CyberHand-4K.mp4")
        print_film(1080 if hd else 2160, dest)
