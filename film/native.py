"""Lossless art plates rendered by CyberHand. They use the luma plane as a
four-channel contact sheet. No color conversion should touch the coverage.
"""

from pathlib import Path

import av
import numpy as np

ROOT = Path(__file__).resolve().parents[1]


class Native:
    def __init__(self, name):
        self.path = ROOT / "assets" / f"{name}.mkv"
        self.container = av.open(str(self.path))
        stream = self.container.streams.video[0]
        self.width = stream.width
        self.height = stream.height // 4
        self.at = -1
        self.reader = self.container.decode(video=0)
        self.frame = None

    def read(self, index):
        if index < self.at or index > self.at + 60:
            # H.264 lossless sequences have one key frame per second.
            self.container.seek(index * 1_000_000 // 60)
            self.reader = self.container.decode(video=0)
            self.at = -1
        while self.at < index:
            pic = next(self.reader)
            self.at = round(pic.time * 60)
            if self.at == index:
                plane = np.frombuffer(pic.planes[0], np.uint8)
                channels = plane.reshape(4, self.height, -1)[:, :, : self.width]
                self.frame = np.ascontiguousarray(channels.transpose(1, 2, 0))
        if self.at != index:
            raise ValueError(f"{self.path.name} missing frame {index}")
        return self.frame

    def close(self):
        self.container.close()


if __name__ == "__main__":
    for name, length in (("pointer", 720), ("voice", 504)):
        plate = Native(name)
        with (ROOT / ".cache" / "plates" / f"{name}.rgba").open("rb") as raw:
            for i in range(length):
                actual = plate.read(i)
                assert raw.read(actual.nbytes) == actual.tobytes(), (name, i)
            assert not raw.read(1)
        plate.close()
        print(name, length, "frames identical", flush=True)
