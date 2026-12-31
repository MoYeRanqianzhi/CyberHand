"""Export a stand-alone copy of the lesson from one committed revision.

Only the editor needs a Git checkout. A viewer can unzip the result and
build the movies without the product repository, private recordings, model
weights or a sibling worktree. Use the standard library for the export so
it also works on a clean clone before the rendering environment is set up.
"""
from argparse import ArgumentParser
from hashlib import file_digest
from pathlib import Path, PurePosixPath
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo
import posixpath
import re
import subprocess

ROOT = Path(__file__).resolve().parent
BASE = "CyberHand-01"
GUIDES = ("docs/tutorial-video.md", "docs/tutorial-video.en.md")
SOURCES = ("tutorial", *GUIDES, "LICENSE", ".gitignore", ".gitattributes")
README = """# CyberHand 01 · 安装与配置  /  Installation and setup

[制作指南](docs/tutorial-video.md) · [English production guide](docs/tutorial-video.en.md)

解压后，在本文件所在目录运行下方命令。需要 uv 和 Python 3.12。首次运行会安装锁定的依赖。
成片、播放器和两个学习资料包生成在 `tutorial/release/`。打开 `index.html` 即可播放。
原生画面和双语定稿配音都在包内。重建影片无需模型或账号。重拍产品界面需要完整仓库。

Extract the folder and run this command next to the README with uv and Python 3.12.
The first run installs the locked dependencies. Open `tutorial/release/index-en.html` to watch.
The native artwork and both AI narration tracks are included. Reshooting the interface requires the full repository.

~~~sh
uv run --project tutorial --frozen python tutorial/build.py
~~~

只构建讲义包  /  Build only the companion guide

~~~sh
uv run --project tutorial --frozen python tutorial/build.py --guides-only
~~~

[代码 MIT / Code](LICENSE) · [曼波 AI 合成配音 CC BY-NC-SA 4.0 / AI-generated Manbo narration](tutorial/assets/narration/CREDITS.txt) · [字体 SIL OFL 1.1 / Fonts](tutorial/assets/fonts/)

Source revision  {revision}
"""


def portable_guide(data, product):
    """Only the three external product manuals live outside the bundle."""
    prefix = "https://github.com/MoYeRanqianzhi/CyberHand/blob/" + product + "/docs/"
    return re.sub(r"\]\((install|configuration|harness)\.md",
                  lambda m: "](" + prefix + m[1] + ".md", data.decode("utf-8")).encode("utf-8")


def include(name):
    # git archive already excludes untracked work. Refuse a mistakenly
    # committed model or cache too, before it can reach the public ZIP.
    path = PurePosixPath(name)
    if name in SOURCES[1:]:
        return
    suffixes = {".html", ".js", ".json", ".jsonl", ".lock", ".md", ".opus", ".png",
                ".py", ".rs", ".toml", ".ttf", ".txt", ".webp", ".z"}
    if (path.parts[0] != "tutorial" or path.suffix not in suffixes or ".local." in name
            or any(part.startswith(".") or part in {"release", "__pycache__"} for part in path.parts)):
        raise ValueError("Review unexpected lesson source before export: " + name)


def export(folder):
    def git(*args):
        return subprocess.check_output(["git", "-C", ROOT.parent, *args],
                                       text=True, encoding="utf-8").strip()
    if Path(git("rev-parse", "--show-toplevel")).resolve() != ROOT.parent:
        raise ValueError("Run the exporter from the CyberHand repository")
    revision = git("rev-parse", "HEAD")
    folder.mkdir(exist_ok=True, parents=True)
    target = folder / (BASE + "-source.zip")
    with TemporaryDirectory(dir=folder) as temp:
        tracked, output = Path(temp) / "tracked.zip", Path(temp) / target.name
        git("archive", "--format=zip", "--output=" + str(tracked.resolve()), revision, "--", *SOURCES)
        with ZipFile(tracked) as inputs, ZipFile(output, "w") as bundle:
            # Get the product revision from the snapshot itself, even if
            # the working directory currently holds different capture code.
            hook = inputs.read("tutorial/capture/record.py").decode("utf-8")
            product = re.search(r'^REV = "([a-f0-9]{40})"', hook, re.MULTILINE)
            if not product:
                raise ValueError("Missing pinned product revision")
            stamp = inputs.infolist()[0].date_time

            def add(name, data):
                info = ZipInfo(BASE + "/" + name, stamp)
                info.create_system = 3
                info.external_attr = 0o100644 << 16
                bundle.writestr(info, data, compress_type=ZIP_DEFLATED, compresslevel=5)

            add("README.md", README.format(revision=revision).encode("utf-8"))
            for item in inputs.infolist():
                if item.is_dir():
                    continue
                name = item.filename
                include(name)
                data = inputs.read(item)
                if name in GUIDES:
                    data = portable_guide(data, product[1])
                add(name, data)
            bundle.comment = revision.encode("ascii")
        with ZipFile(output) as bundle:
            bad = bundle.testzip()
            if bad:
                raise ValueError("Archive failed its CRC check: " + bad)
            # Ensure relative links will work outside the checkout. A
            # directory link is valid when at least one child ships.
            names = set(bundle.namelist())
            for name in sorted(n for n in names if n.endswith(".md")):
                for ref in re.findall(r"\]\(([^) ]+)\)", bundle.read(name).decode("utf-8")):
                    if ":" in ref or ref.startswith("#"):
                        continue
                    path = posixpath.normpath(posixpath.join(posixpath.dirname(name), ref.split("#")[0]))
                    if path not in names and not any(n.startswith(path + "/") for n in names):
                        raise ValueError(f"Missing source link in {name}: {ref}")
        with output.open("rb") as data:
            digest = file_digest(data, "sha256").hexdigest()
        output.replace(target)
        target.with_suffix(".zip.sha256").write_text(
            digest + "  " + target.name + "\n", encoding="utf-8", newline="\n")
    print(target, len(names), "files from", revision, digest)


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--folder", type=Path, default=ROOT / "release")
    export(parser.parse_args().folder)
