"""Import just the pinned BertVITS2pp code and two models into this checkout.

Rebuilding the videos never imports Torch. This additional step is only for
re-recording speech. Keep the upstream data cards and the noncommercial
checkpoint licence next to their respective files, outside the source tree.
"""
from argparse import ArgumentParser
from hashlib import file_digest, sha256
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
from urllib.parse import quote
from urllib.request import urlopen
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / ".build"
CODE = BUILD / "BertVITS2pp"
REV = "f39efda665ac435dae77c0711df3111d72a4ce7b"
GIT = "https://github.com/KdaiP/BertVITS2pp.git"
PARTS = ["models", "tokenizer", "wrappers", "LICENSE"]
VOICE = "outputs"
BERT = "pretrained/ModernBERT-CJE-large"
REPOS = {VOICE: "KdaiP/BertVITS2pp_finetuned", BERT: "KdaiP/ModernBERT-CJE-large"}
# Digests are also enforced when using a local checkout. The network path
# cannot silently switch an executable model to another version.
FILES = {
    VOICE: {
        "曼波.pt": "d589ae1caa3283bf7afa1fed9dea51f949767f5b0b2d7de2b443dd7990ce07b2",
        "LICENSE": "e66c269d4819aaab34b49ef5220c4ddab6756f21bb5180761a4eb8561f2b7bbd",
        "README.md": "e0feee696d11764b4b062ec38b268e6c0662c3ca813768f941de511bd6675c27",
    },
    BERT: {
        "model.safetensors": "fc53eeb22ec6a24991ce2bf90b59261b86a75787d32535a245e63b5a3af77755",
        "config.json": "ce89d41ebf6e5fddec8dfb3dd731018d6985cb5de58b022a7d48591777bd1a85",
        "tokenizer_config.json": "381390614f3ea82b2dc979f2f985689300ababd3f84a67c92c4183c8aacfab5a",
        "tokenizer.json": "4b383d5c1ba8340fd6e655c05bd6999008596656ead6cfcbd674d498f4d01336",
        "README.md": "76eebbe1f3336883b205b1757d9e64fb6a91572975fc98a8bf5a4e84f262808d",
    },
}


def digest(path):
    with path.open("rb") as f:
        return file_digest(f, "sha256").hexdigest()


def source_hash(root):
    h = sha256()
    for part in PARTS:
        directory = root / part
        files = directory.rglob("*") if directory.is_dir() else [directory]
        for file in sorted(files, key=lambda f: f.as_posix()):
            if file.is_file() and "__pycache__" not in file.parts:
                h.update(file.relative_to(root).as_posix().encode() + b"\0")
                h.update(bytes.fromhex(digest(file)))
    return h.hexdigest()


def verify(root=CODE):
    if source_hash(root) != SOURCE:
        raise ValueError("BertVITS2pp code differs from the pinned export")
    for folder, members in FILES.items():
        for name, expected in members.items():
            if digest(root / folder / name) != expected:
                raise ValueError(f"Changed asset: {folder}/{name}")
    print("Verified", REV, "and both models", flush=True)


def prepare(local):
    if CODE.exists():
        verify()
        return
    BUILD.mkdir(exist_ok=True)
    with TemporaryDirectory(dir=BUILD) as tmp:
        staging = Path(tmp) / "export"
        checkout = local
        if not checkout:
            checkout = Path(tmp) / "upstream"
            subprocess.run(["git", "init", "--quiet", checkout], check=True)
            subprocess.run(["git", "-C", checkout, "fetch", "--depth=1", GIT, REV], check=True)
        z = Path(tmp) / "project.zip"
        # git archive reads the recorded tree, never private files or
        # changes in an author's checkout. Do not run upstream setup files.
        subprocess.run(["git", "-C", checkout, "archive", "--format=zip",
                        f"--output={z}", REV, *PARTS], check=True)
        with ZipFile(z) as archive:
            archive.extractall(staging)
        if source_hash(staging) != SOURCE:
            raise ValueError("Unexpected upstream archive")
        for folder, members in FILES.items():
            (staging / folder).mkdir(parents=True)
            for name, expected in members.items():
                path = staging / folder / name
                if local:
                    shutil.copyfile(local / folder / name, path)
                else:
                    url = f"https://huggingface.co/{REPOS[folder]}/resolve/main/{quote(name)}"
                    with urlopen(url, timeout=120) as response, path.open("xb") as out:
                        shutil.copyfileobj(response, out, 1024 * 1024)
                if digest(path) != expected:
                    raise ValueError(f"Digest mismatch for {folder}/{name}. Use a matching local snapshot.")
        verify(staging)
        staging.rename(CODE)


SOURCE = "b99e59b3d6a0fdac3c79ef23edec87edf156d436919b05c2db00236d4a89937c"


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--local", type=Path, help="Existing BertVITS2pp Git checkout with models")
    group.add_argument("--fetch", action="store_true", help="Opt in to GitHub and Hugging Face downloads")
    group.add_argument("--check", action="store_true")
    option = parser.parse_args()
    if option.check:
        verify()
    else:
        prepare(option.local)
