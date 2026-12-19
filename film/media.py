"""Expose photographed frames to the edit monitor and its filmstrips.

The editor looks back in time at its own footage. Bake those references
in ascending frame order so the image inside the image is a real earlier
edit. At full resolution the camera dives through the glass into part 4.
"""

from pathlib import Path
import argparse
import av
import cv2
import numpy as np

from choreography import frame

CACHE = Path(__file__).resolve().parents[1] / ".cache"
MEDIA = CACHE / "edit"
MEDIA.mkdir(parents=True, exist_ok=True)
CLIPS = [
    [38, 87, 138, 177, 221, 254],
    [315, 354, 386, 427, 501, 542, 644, 702, 746],
    [825, 865, 912, 970, 1034, 1078, 1141, 1213, 1260, 1325, 1385, 1433, 1487],
    [1506, 1578, 1664, 1719, 1811, 1870, 1956, 2016],
    [2136, 2190, 2244, 2282, 2348, 2416, 2500, 2600, 2717, 2758],
    [2809, 2861, 2912, 2980, 3024, 3079, 3158, 3248, 3294],
    [3350, 3405, 3467, 3517, 3566],
]


def filename(i):
    return MEDIA / f"take-{i:04d}.jpg"


def needed():
    return sorted({frame(i / 60) for i in range(1488, 2136)} | set(sum(CLIPS, [])))


def bake_master(part, start, stop):
    """A ProRes intra frame can be addressed directly, including backwards
    shuttle moves. Decode in the same colour matrix as the film print.
    """
    path = CACHE / f"part{part}.mov"
    with av.open(str(path)) as movie:
        stream = movie.streams.video[0]
        stream.thread_type = "SLICE"
        stream.thread_count = 5
        for i in needed():
            if not start <= i < stop:
                continue
            cursor = round((i - start) / (stream.time_base * 60))
            movie.seek(cursor, stream=stream)
            pic = next(movie.decode(stream))
            assert abs(pic.pts - cursor) < 1, (i, pic.pts, cursor)
            width = 3840 if i in [1487, 2136] else 1536
            rgb = pic.reformat(
                width=width,
                height=width * 9 // 16,
                format="bgr24",
                src_colorspace="ITU709",
                interpolation="BICUBIC",
            ).to_ndarray()
            if not cv2.imwrite(str(filename(i)), rgb, [cv2.IMWRITE_JPEG_QUALITY, 98]):
                raise IOError(filename(i))
    print("Printed source", part, flush=True)


def recurse():
    # Inserts that point into the future are only thumbnail strips, too
    # small to see a second level of recursion. An earlier edit gives
    # those strips the same monitor image at every camera distance.
    from render import Set

    camera = Set(1536, 864)
    try:
        for i in needed():
            if not 1488 <= i < 2136:
                continue
            if i <= frame(i / 60) < 2136:
                raise ValueError("Monitor would read its own unfinished frame")
            rgb = np.frombuffer(camera.render(i), np.uint8).reshape(864, 1536, 3)
            if not cv2.imwrite(str(filename(i)), rgb[:, :, ::-1], [cv2.IMWRITE_JPEG_QUALITY, 98]):
                raise IOError(filename(i))
    finally:
        camera.close()


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("parts", nargs="+", choices=["1", "2", "4", "5", "edit"])
    for part in p.parse_args().parts:
        if part == "edit":
            recurse()
        else:
            start, stop = {"1": (0, 792), "2": (792, 1488), "4": (2136, 2784), "5": (2784, 3600)}[part]
            bake_master(part, start, stop)
