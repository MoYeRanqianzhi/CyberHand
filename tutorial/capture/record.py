"""Record native, bilingual lesson plates from an isolated product tree.

No dependency on a second worktree. Keep runtime homes private and overlay
only test entry points in an exported copy. The product executable, its
per-user configuration and the foreground desktop remain untouched.
"""
from argparse import ArgumentParser
from hashlib import sha256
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
         "reply.rs": "delivery.rs", "tray.rs": "tray.rs"}


def routes():
    """Use the same IDs and switches for the capture, local test and guides."""
    rows = json.loads((ROOT / "lessons/routes.json").read_text(encoding="utf-8"))
    return {row["id"]: row for row in rows}


def tray_closeup(source):
    """Specialize the pinned Harness shader for a large teaching plate.

    Sampling lens() on a denser grid alone magnifies its three one-pixel
    coverage ramps along with the design. Keep each edge's 50% contour,
    but evaluate its coverage in *output* pixels. The native shader and
    its lighting still come from the exact same archived source.
    """
    start = source.index(b"fn lens(")
    shader = source[start:source.index(b"\n}", start) + 2]
    changes = {
        b"fn lens(x: f32, y: f32)": b"fn lesson_lens(x: f32, y: f32, scale: f32)",
        b"(shape + 2.9).clamp": b"((shape + 2.4) * scale + 0.5).clamp",
        b"face, shape + 1.55": b"face, (shape + 1.05) * scale + 0.5",
        b"rgba(color, d + 0.5)": b"rgba(color, d * scale + 0.5)",
    }
    for original, replacement in changes.items():
        if shader.count(original) != 1:
            raise ValueError("Review changed tray geometry before recording a close-up.")
        shader = shader.replace(original, replacement)
    return b"\n#[cfg(test)]\n" + shader + b"\n"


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
            data = z.read(rel)
            if source == "tray.rs":
                data += tray_closeup(data)
            data += b"\n" + (HERE / source).read_bytes()
            if not path.exists() or path.read_bytes() != data:
                path.write_bytes(data)


def inputs(cases):
    for lang in ("zh", "en"):
        (OUT / lang).mkdir(exist_ok=True, parents=True)
    drafts = json.loads((ROOT / "lessons" / "prompts.json").read_text(encoding="utf-8"))
    replies = ROOT / "assets" / "replies.json"
    cards = json.loads(replies.read_text(encoding="utf-8")) if replies.is_file() else {}
    studio = next(row for row in cases if row["id"] == "studio")
    if set(cards) != {"zh", "en"}:
        raise ValueError("Record both replies with capture/reply.py before taking the surfaces.")
    for language, item in cards.items():
        # Never reuse a show card from a different local model. The text
        # may look identical, but that would skip the real tool exercise.
        if item["prompt"] != drafts[language + "/hello"] or item["model"] != studio["model"]:
            raise ValueError("Record a fresh " + language + " reply for " + studio["model"])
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


def shoot(offline, *, prepare_reply=False):
    """Build the ignored recording hooks, with or without running the shoot.

    A changed studio route needs a fresh show card before any graphics
    are recorded. Building the test executable independently avoids a
    circular dependency on that card and keeps Cargo's target layout
    out of the recording instructions.
    """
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
    if prepare_reply:
        # Cargo reports the actual path, including a target-specific hash.
        # The default human progress and build diagnostics stay on stderr.
        result = subprocess.run(cmd + ["--no-run", "--message-format=json-render-diagnostics"],
                                cwd=directory, env=env, check=True, stdout=subprocess.PIPE,
                                encoding="utf-8")
        tests = [Path(row["executable"]) for row in map(json.loads, result.stdout.splitlines())
                 if row.get("executable") and row["target"]["name"] == "cyberhand_harness"
                 and row["profile"]["test"]]
        if len(tests) != 1 or not tests[0].is_file():
            raise RuntimeError("Cannot identify the Harness test executable in Cargo's output")
        print(tests[0])
        return
    # list.json is written before the first WGPU readback and the raw
    # directory can contain plates from a previous shoot. Mark it complete
    # only when the test returns successfully, even on a same-input retry.
    receipt = OUT / "complete.sha256"
    receipt.write_text("recording\n", encoding="ascii")
    fingerprint = sha256((OUT / "list.json").read_bytes()).hexdigest()
    subprocess.run(cmd + ["render::tests::course_plates", "--", "--exact", "--ignored",
                          "--nocapture"], cwd=directory, env=env, check=True)
    receipt.write_text(fingerprint + "\n", encoding="ascii")


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--test", action="store_true", help="Take only the local and Go routes")
    mode.add_argument("--prepare-reply", action="store_true",
                      help="Print the test executable for reply.py without taking any surfaces")
    args = parser.parse_args()
    if not args.prepare_reply:
        catalog = routes()
        cases = [catalog.pop("studio")]
        cases.extend(r for r in catalog.values() if not args.test or r["id"] == "go")
        inputs(cases)
    shoot(args.offline, prepare_reply=args.prepare_reply)
