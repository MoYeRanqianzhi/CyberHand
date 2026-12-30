"""Render a bilingual fit study with the actual CyberHand editor.

A pinned archive keeps the user's checkout, active session, language and
shipping binaries independent from the study. No window, live conversation,
credentials, monitor capture or mock control drawing is required.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
from zipfile import ZipFile

import numpy as np
from PIL import Image, ImageOps

STUDY = Path(__file__).resolve().parent
CACHE = STUDY.parent / ".cache"
REV = "9448ab840802534ff5a26a61abe01ff05f3d4165"
SOURCE = CACHE / f"source-{REV}"
HOOK = "crates/harness/src/render/tests.rs"
TEST = "render::tests::launch_ui_reference"


def install():
    """Append just the GPU test. Keep the native shader and layout intact."""
    CACHE.mkdir(exist_ok=True)
    archive = CACHE / f"production-{REV}.zip"
    if not archive.exists():
        subprocess.run(["git", "archive", "--format=zip", f"--output={archive}", REV, "--",
                        ".cargo", "Cargo.toml", "Cargo.lock", ".agents/builtin", ".agents/skills",
                        "src", "crates", "tests", "README.md", "LICENSE", "docs"],
                       cwd=STUDY.parent, check=True)
    with ZipFile(archive) as bundle:
        if bundle.comment.decode() != REV:
            raise RuntimeError("Expected the original product revision")
        # The archive's directory is private to this check. Recreate any
        # changed files before each run, keeping identical mtimes so Cargo
        # can reuse its build without consuming the user's regular target.
        for name in bundle.namelist():
            if name.endswith("/"):
                continue
            wanted = bundle.read(name)
            if name == HOOK:
                wanted += b"\n" + (STUDY / "harness.rs").read_bytes()
            output = SOURCE / name
            if not output.exists() or output.read_bytes() != wanted:
                output.parent.mkdir(exist_ok=True, parents=True)
                output.write_bytes(wanted)


def reference(desktop, scale, folder, center):
    folder.mkdir(exist_ok=True, parents=True)
    # WIDTH includes 32 logical pixels of shadow on all sides. This is a
    # camera magnification, independent of the host monitor's DPI setting.
    width, height = 624*scale, 128*scale
    left, top = round(center[0]-width/2), round(center[1]-60*scale)
    rect = left, top, left+width, top+height
    if min(left, top) < 0 or rect[2] > desktop.width or rect[3] > desktop.height:
        raise ValueError("The full window including the shadow must fit the background")
    crop = desktop.convert("RGB").crop(rect)
    (folder/"crop.bgra").write_bytes(crop.convert("RGBA").tobytes("raw", "BGRA"))
    info = json.loads((STUDY/"brief.json").read_text(encoding="utf-8"))
    info.update(scale=scale, revision=REV, rect=rect)
    (folder/"input.json").write_text(json.dumps(info, ensure_ascii=False), encoding="utf-8")
    install()
    env = dict(os.environ, CH_REFERENCE_DIR=str(folder), CARGO_TARGET_DIR=str(CACHE/"cargo"))
    # For a Windows host with Git for Windows, its bundled Perl can also
    # satisfy libaom's configure step. Preserve any existing tool selection.
    if os.name == "nt" and not shutil.which("perl"):
        tools = Path(shutil.which("git")).parents[1]/"usr"/"bin"
        if (tools/"perl.exe").exists():
            env["PATH"] += os.pathsep+str(tools)
    subprocess.run(["cargo", "test", "--locked", "-j", "10", "-p", "cyberhand-harness",
                    "--lib", TEST, "--", "--exact", "--ignored", "--nocapture"],
                   cwd=SOURCE, env=env, check=True)
    result = json.loads((folder/"readback.json").read_text(encoding="utf-8"))
    if len(result) != 10:
        raise ValueError("Expected five editor states per language")
    for row in result:
        key = row["locale"]+"-"+row["state"]
        pixels = np.fromfile(folder/(key+".rgba"), np.uint8).reshape(height, width, 4)
        # Match the product's preview_glass_on_contrasting_desktops.
        # The renderer returns premultiplied 8-bit color in display space.
        trans = 255 - pixels[:, :, 3:].astype(np.uint16)
        rgb = pixels[:, :, :3] + (trans*np.asarray(crop) + 127)//255
        plate = Image.fromarray(np.minimum(rgb, 255).astype(np.uint8))
        plate.save(folder/(key+".png"))
        if row["state"] == "draft":
            full = desktop.copy()
            full.paste(plate, (left, top))
            full.save(folder/(row["locale"]+".png"))
        print(key, row["action"], row["caret"], "of", row["visible"], row["cards"], "attachments")
    return folder


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--desktop", type=Path, help="An original still from the lighting study")
    parser.add_argument("--scale", type=int, default=5)
    parser.add_argument("--y", type=float, default=.53)
    parser.add_argument("--folder", type=Path, default=CACHE/"ui-check")
    args = parser.parse_args()
    if args.desktop:
        with Image.open(args.desktop) as pic:
            background = ImageOps.fit(pic.convert("RGB"), (3840, 2160))
    else:
        # A neutral desk isolates type fitting and action-state checks.
        background = Image.new("RGB", (3840, 2160), "#dce8f6")
    reference(background, args.scale, args.folder.resolve(),
              (background.width/2, background.height*args.y))
