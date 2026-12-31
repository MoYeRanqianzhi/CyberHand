"""Record native, bilingual lesson plates from an isolated product tree.

No dependency on a second worktree. Keep runtime homes private and overlay
only test entry points in an exported copy. The product executable, its
per-user configuration and the foreground desktop remain untouched.
"""
from argparse import ArgumentParser
from pathlib import Path
from zipfile import ZipFile
import json
import os
import shutil
import subprocess
from PIL import Image

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
REPO = ROOT.parent
BUILD = ROOT / ".build"
OUT = BUILD / "native"
PRODUCT = BUILD / "product"
REV = "33b01465f3841929320187ddcab5b898e3cc2f79"
HOOKS = {"catalog.rs": "providers.rs", "plates.rs": "render/tests.rs", "pointer.rs": "pointer.rs",
         "reply.rs": "delivery.rs"}


def export():
    archive = BUILD / ("product-" + REV[:7] + ".zip")
    if not archive.exists():
        subprocess.run(["git", "-C", REPO, "archive", REV, "--format=zip",
                        f"--output={archive}"], check=True)
    with ZipFile(archive) as z:
        if not (PRODUCT / "Cargo.toml").exists():
            z.extractall(PRODUCT)
        for source, target in HOOKS.items():
            rel = "crates/harness/src/" + target
            path = PRODUCT / rel
            data = z.read(rel) + b"\n" + (HERE / source).read_bytes()
            if not path.exists() or path.read_bytes() != data:
                path.write_bytes(data)


def inputs(cases):
    for lang in ("zh", "en"):
        (OUT / lang).mkdir(exist_ok=True, parents=True)
    drafts = json.loads((ROOT / "lessons" / "prompts.json").read_text(encoding="utf-8"))
    replies = ROOT / "assets" / "replies.json"
    cards = json.loads(replies.read_text(encoding="utf-8")) if replies.is_file() else {}
    for language, item in cards.items():
        assert item["prompt"] == drafts[language + "/hello"]
    (OUT / "list.json").write_text(json.dumps({"cases": cases, "prompts": drafts, "cards": cards},
                                   ensure_ascii=False, indent=2), encoding="utf-8")
    with Image.open(ROOT / "assets" / "desk.webp") as still:
        desktop = still.convert("RGBA")
        for name, w, h in (("paper", 3180, 2172), ("editor", 3120, 640)):
            # Both surfaces sample the same physical region of the glass.
            # Do not feed a previous frame of text into its own blur.
            x, y = (desktop.width - w) // 2, (desktop.height - h) // 2
            assert x >= 0 and y >= 0
            crop = desktop.crop((x, y, x + w, y + h))
            (OUT / (name + ".bgra")).write_bytes(crop.tobytes("raw", "BGRA"))


def shoot(offline):
    export()
    env = dict(os.environ, CARGO_TARGET_DIR=str(BUILD / "cargo"), CYBERHAND_COURSE=str(OUT),
               CYBERHAND_HOME=str(BUILD / "course-user"))
    if os.name == "nt" and not shutil.which("perl"):
        git = Path(shutil.which("git")).parents[1] / "usr" / "bin"
        if (git / "perl.exe").exists():
            env["PATH"] += os.pathsep + str(git)
    # Cargo merges target flags from ancestor configurations. Start from
    # the outermost matching repository to avoid changing the build twice.
    directory = REPO
    if REPO.parent.name == ".worktrees":
        config = ".cargo/config.toml"
        outer = REPO.parent.parent
        if (outer / config).exists() and (outer / config).read_bytes() == (REPO / config).read_bytes():
            directory = outer
    cmd = ["cargo", "test", "--release", "--locked", "--lib", "--manifest-path",
           str(PRODUCT / "Cargo.toml"), "-j", "10", "-p", "cyberhand-harness"]
    if offline:
        cmd.append("--offline")
    subprocess.run(cmd + ["render::tests::course_plates", "--", "--exact", "--ignored",
                          "--nocapture"], cwd=directory, env=env, check=True)


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--test", action="store_true")
    args = parser.parse_args()
    cases = [dict(id="studio", api="openai-completions", base="http://127.0.0.1:11434/v1",
                  model="qwen3:4b", detail=True)]
    routes = json.loads((ROOT / "lessons" / "routes.json").read_text(encoding="utf-8"))
    cases.extend(r for r in routes if not args.test or r["id"] == "go")
    inputs(cases)
    shoot(args.offline)
