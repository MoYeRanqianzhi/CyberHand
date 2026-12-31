"""Verify the two published programs in a temporary, non-personal install.

Recording maintenance only. A normal film rebuild never installs CyberHand,
Node, GitHub assets or vendor credentials. The npm prefix is a staging dir.
Short names must actually resolve there. Preserve the version lines verbatim.
"""
from argparse import ArgumentParser
from pathlib import Path
from tempfile import TemporaryDirectory
import json
import os
import shutil
import subprocess

from check_header import BUILD, isolated

ASSETS = BUILD.parent / "assets"
VERSION = "0.1.0-alpha.20"


def stage(prefix, install):
    with TemporaryDirectory(dir=BUILD) as private:
        home = Path(private)
        env = isolated(home)
        env.update(npm_config_prefix=str(prefix), npm_config_cache=str(BUILD / "npm-cache"),
                   npm_config_userconfig=str(home/"empty.npmrc"))
        npm = shutil.which("npm.cmd" if os.name == "nt" else "npm")
        node = shutil.which("node")
        if npm is None or node is None:
            raise FileNotFoundError("Install Node.js and npm for this extra capture step")

        def run(*argv):
            result = subprocess.run(argv, cwd=home, env=env, capture_output=True, check=True,
                                    encoding="utf-8", timeout=300)
            return result.stdout.strip()

        if install:
            if not prefix.is_relative_to(BUILD):
                raise ValueError("Capture prefix must be inside the build directory.")
            run(npm, "i", "-g", "--include=optional", "--allow-scripts=cyberhand", "cyberhand@" + VERSION)
        folder = prefix if os.name=="nt" else prefix / "bin"

        def entry(short):
            return folder / (short + (".cmd" if os.name=="nt" else ""))

        results = {cmd+" --version":run(exe,"--version")
                   for cmd,exe in (("node",node),("npm",npm),("ch",entry("ch")),("chh",entry("chh")))}
        assert results["ch --version"] == "cyberhand " + VERSION
        assert results["chh --version"] == "cyberhand-harness " + VERSION
        target = home / "isolated-skills"
        run(entry("ch"),"skill","install","both","--dir",target)
        assert all((target / ("cyberhand-"+part) / "SKILL.md").is_file() for part in ("cli","harness"))
        (ASSETS / "commands.json").write_text(json.dumps(results,indent=2)+"\n",encoding="utf-8")
        print(results, "Both skills installed in the temporary directory.")


if __name__ == "__main__":
    ap=ArgumentParser(description=__doc__)
    ap.add_argument("--install",action="store_true")
    ap.add_argument("--prefix",type=Path,default=BUILD/"npm-stage")
    BUILD.mkdir(exist_ok=True)
    args=ap.parse_args()
    stage(args.prefix.resolve(),args.install)
