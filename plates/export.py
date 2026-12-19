"""Expose offline artwork in a throwaway archive of the original Rust project."""

from pathlib import Path
from subprocess import PIPE, Popen, run
from zipfile import ZipFile
import os
import shutil

import numpy as np
from scipy.io import wavfile
from scipy.signal import resample_poly

ROOT = Path(__file__).resolve().parents[1]
REV = "e48ed1339c17a037c0129f04fb6e202b8979ed1b"
TEMP = ROOT / ".cache"
CODE = TEMP / "engine"
OUT = TEMP / "plates"


def install() -> None:
    # A git archive has no worktree metadata. All test-only hooks go in
    # that copy, even when the working source contains uncommitted edits.
    pack = TEMP / "engine.zip"
    if not pack.exists():
        run(
            [
                "git",
                "archive",
                "--format=zip",
                f"--output={pack}",
                REV,
                "--",
                "Cargo.toml",
                "Cargo.lock",
                "src",
                "crates",
                "tests",
            ],
            check=True,
        )
    with ZipFile(pack) as archive:
        if archive.comment.decode() != REV:
            raise ValueError("Expected the pinned engine archive")
        if not (CODE / "Cargo.toml").exists():
            archive.extractall(CODE)
        # The shipping UI requests the GLES minimum (2048). An eightfold
        # close-up needs a larger render target, with unchanged shaders.
        name = "crates/harness/src/render.rs"
        graphics = archive.read(name).replace(
            b"required_limits: Limits::downlevel_webgl2_defaults(),",
            b"required_limits: Limits { max_texture_dimension_2d: 4096, ..Limits::downlevel_webgl2_defaults() },",
        )
        if (CODE / name).read_bytes() != graphics:
            (CODE / name).write_bytes(graphics)
        additions = {
            "computer-use/src/lib.rs": """
#[cfg(test)]
extern crate self as cyberhand_computer_use;
#[cfg(test)]
#[path = "../../harness/src/pointer.rs"]
mod film_pointer;
""",
            "computer-use/src/cursor/render.rs": "points.rs",
            "harness/src/audio.rs": "levels.rs",
            "harness/src/render/tests.rs": "voice.rs",
        }
        for path, extra in additions.items():
            rel = "crates/" + path
            if extra.endswith(".rs"):
                extra = (ROOT / "plates" / extra).read_text("utf-8")
            data = archive.read(rel) + b"\n" + extra.encode()
            if (CODE / rel).read_bytes() != data:
                (CODE / rel).write_bytes(data)


def export() -> None:
    OUT.mkdir(exist_ok=True, parents=True)
    install()
    sr, audio = wavfile.read(ROOT / "assets/dialogue.wav")
    # Keep the invocation out of the take. The recording clock starts
    # on the first frame of the compact glass, at 4.8 seconds.
    take = audio[48 * sr // 10 : 132 * sr // 10].astype(float)
    data = resample_poly(take, 16000, sr)
    assert len(data) == 134400
    np.clip(data, -32768, 32767).astype("<i2").tofile(OUT / "take.s16")
    run(
        [
            "cargo",
            "test",
            "--locked",
            "--manifest-path",
            str(CODE / "Cargo.toml"),
            "-j",
            "4",
            "-p",
            "cyberhand-harness",
            "-p",
            "cyberhand-computer-use",
            "--lib",
            "--bin",
            "cyberhand-harness",
            "film_",
            "--",
            "--nocapture",
        ],
        env=dict(os.environ, PLATES=str(OUT)),
        check=True,
        cwd=ROOT,
    )
    agents = ROOT / "assets" / "agents"
    agents.mkdir(exist_ok=True)
    for img in OUT.glob("agent-*.png"):
        shutil.copyfile(img, agents / img.name)
    pack("pointer", 340, 390, 720)
    pack("voice", 3328, 1024, 504)


def pack(name, width, height, count):
    # Stack four single-channel planes as full range luma. This preserves
    # the premultiplied color of the finest rims without chroma subsampling.
    frames = np.memmap(
        OUT / f"{name}.rgba", np.uint8, "r", shape=(count, height, width, 4)
    )
    dest = ROOT / "assets" / f"{name}.mkv"
    with Popen(
        [
            "ffmpeg",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "gray",
            "-s",
            f"{width}x{4*height}",
            "-r",
            "60",
            "-i",
            "-",
            "-an",
            "-c:v",
            "libx264",
            "-threads",
            "5",
            "-crf",
            "0",
            "-pix_fmt",
            "gray",
            "-preset",
            "fast",
            "-g",
            "60",
            str(dest),
        ],
        stdin=PIPE,
    ) as pipe:
        for rgba in frames:
            pipe.stdin.write(np.ascontiguousarray(rgba.transpose(2, 0, 1)))
        pipe.stdin.close()
        if pipe.wait():
            raise RuntimeError(f"Failed to encode {name}")


if __name__ == "__main__":
    export()
