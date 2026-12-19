"""Build the documented Rust host independently of the CyberHand workspace."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from package import check_imports


def build(host):
    root = Path(__file__).resolve().parents[2]
    library = root / "crates/computer-use"
    readme = (library / "README.md").read_text(encoding="utf-8")
    # Use the snippets an embedder actually sees. Cargo reads configuration
    # from the host's ancestors, so building from the repository would mask a
    # missing native link setting or a feature supplied only by the CLI.
    config, deps = re.findall(r"^```toml\n(.*?)^```", readme, re.M | re.S)
    example = re.search(r"^```rust\n(.*?)^```", readme, re.M | re.S)[1]
    deps = deps.replace('"crates/computer-use"', json.dumps(library.as_posix(), ensure_ascii=False))
    if os.name == "nt":
        # The temporary host lives outside the checkout. Resolve the CMake
        # file against the same source tree as the Rust path dependency.
        toolchain = library / "msvc-jpeg.cmake"
        config = config.replace('"crates/computer-use/msvc-jpeg.cmake"',
                                json.dumps(toolchain.as_posix(), ensure_ascii=False))
        (host / ".cargo").mkdir()
        (host / ".cargo/config.toml").write_text(config, encoding="utf-8")
    (host / "src").mkdir()
    (host / "src/main.rs").write_text(example, encoding="utf-8")
    manifest = '[package]\nname = "ch-embed-host"\nversion = "0.0.1"\nedition = "2024"\n\n'
    (host / "Cargo.toml").write_text(manifest + deps, encoding="utf-8")
    # Reuse packages already fetched by the locked build. Cargo replaces
    # the workspace root in this private copy of the lockfile.
    shutil.copyfile(root / "Cargo.lock", host / "Cargo.lock")
    target = Path(os.environ.get("CARGO_TARGET_DIR", root / "target")).resolve()
    subprocess.run(["cargo", "build", "--offline", "--release", "--target-dir", target],
                   cwd=host, check=True)
    tree = subprocess.check_output(["cargo", "tree", "--offline", "--locked", "--color", "never",
                                    "--prefix", "none", "-e", "normal"], cwd=host, text=True)
    names = {line.split()[0] for line in tree.splitlines()}
    unexpected = names & {"cyberhand-cli", "reqwest", "webrtc", "openh264", "rusqlite", "jpeg-encoder"}
    if "cyberhand-computer-use" not in names or unexpected:
        raise SystemExit(f"Unexpected desktop library dependency graph: {sorted(unexpected)}")
    binary = target / "release" / ("ch-embed-host.exe" if os.name == "nt" else "ch-embed-host")
    print(binary.name, "system imports:", ", ".join(sorted(check_imports(binary))))
    return binary


def exercise(binary):
    # Exercise only on a test desktop. The host must return both frames
    # in memory, reuse the task and run with no CLI or service installed.
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp)
        exe = Path(shutil.copy2(binary, home))
        env = dict(os.environ, PATH="", CYBERHAND_HOME=tmp, TEMP=tmp, TMP=tmp, TMPDIR=tmp)
        env.pop("CYBERHAND_SESSION", None)
        output = subprocess.check_output([exe], env=env, cwd=home, timeout=20, text=True)
        if not re.fullmatch(r"([1-9]\d* bytes\n){2}", output):
            raise SystemExit(f"Unexpected screenshot results: {output!r}")
        if len(list((home / "sessions").glob("*.jsonl"))) != 1 or any(home.rglob("*.jpg")):
            raise SystemExit("Expected one task and no screenshot files")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", action="store_true", help="capture twice on an idle test desktop")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="cyberhand-host-") as directory:
        executable = build(Path(directory))
        if args.run:
            exercise(executable)
