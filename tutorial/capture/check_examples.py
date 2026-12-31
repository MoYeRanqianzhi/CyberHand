"""Read every copyable course profile with the real CLI, without a network.

Use a clean configuration home per route. No worker can load an ambient
credential or save over a member's installation. The CLI parses actual JSON
bytes, which catches unsupported fields that a JSON-only test would miss.
"""
from argparse import ArgumentParser
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from check_header import BUILD, isolated

sys.path.insert(0, str(BUILD.parent))
from course import CATALOG  # noqa: E402
from examples import DEMO, VARIABLE, code, files, models, selection  # noqa: E402


def check(binary, key, env_key=False):
    content = files(key)
    if env_key:
        del content["auth.json"]
        content["models.json"] = models(key, VARIABLE)
    with TemporaryDirectory(dir=BUILD) as temp:
        folder = Path(temp)
        for name, data in content.items():
            # Use exactly the indentation, arrays and UTF-8 of the player.
            (folder/name).write_text(code(data) + "\n", encoding="utf-8")
        proc = subprocess.run([binary, "models"], env=isolated(folder), cwd=folder,
                              capture_output=True, timeout=20, check=True)
        reply = json.loads(proc.stdout)
        name = selection(key)
        if reply["agent"] != name or list(reply["models"]) != [name]:
            raise ValueError("Wrong agent default for " + key)
        actual = reply["models"][name]
        for prop in ("api", "input", "output", "tools"):
            if actual[prop] != CATALOG[key][prop]:
                raise ValueError(f"Bad {prop} in {name}")
        if actual["id"] != CATALOG[key]["model"]:
            raise ValueError("Shortened model ID in " + key)
        print(name, ", ".join(actual["input"]), "env" if env_key else "")


if __name__ == "__main__":
    ap = ArgumentParser(description=__doc__)
    ap.add_argument("--cli", type=Path, required=True)
    args = ap.parse_args()
    BUILD.mkdir(parents=True, exist_ok=True)
    for key in CATALOG:
        check(args.cli.resolve(), key)
    check(args.cli.resolve(), DEMO, env_key=True)
