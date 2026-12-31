"""Archive native offscreen frames losslessly against shared reference plates.

All arrays keep the exact premultiplication and coordinates from the renderer.
Snapshot names come from the current shoot manifest, never an old glob of the
recording folder. Directory entries are ordinary PNGs with occasional XOR
pixels, which compress well in the flat, unchanged portions of the UI.
"""
from argparse import ArgumentParser
from concurrent.futures import ThreadPoolExecutor
from functools import lru_cache
from hashlib import sha256
from pathlib import Path
import json
import zlib

from PIL import Image
import numpy as np

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "assets/native"
DIMS = {"page": (3180, 2172), "line": (3120, 640)}


def pack(folder):
    OUT.mkdir(exist_ok=True, parents=True)
    capture = (folder / "list.json").read_bytes()
    stamp = folder / "complete.sha256"
    if not stamp.exists() or stamp.read_text(encoding="ascii").strip() != sha256(capture).hexdigest():
        raise ValueError("Run a complete record.py shoot before packing the native frames.")
    raw = json.loads(capture)
    # Never overwrite the public set with a small --test run. These
    # checks must finish before the first reusable PNG is replaced.
    routes = json.loads((ROOT / "lessons/routes.json").read_text(encoding="utf-8"))
    if {r["id"]: r for r in raw["cases"]} != {r["id"]: r for r in routes}:
        raise ValueError("Expected a full shoot with the current course catalogue.")
    for field, source in (("prompts", "lessons/prompts.json"), ("cards", "assets/replies.json")):
        if raw[field] != json.loads((ROOT / source).read_text(encoding="utf-8")):
            raise ValueError("Reshoot the edited " + source)
    hits = json.loads((folder / "hits.json").read_text(encoding="utf-8"))
    # Reuse the same field layout across providers. Keep all hot zones
    # in a single file, still indexed by the exact hit-test action name.
    cards = json.loads((folder / "cards.json").read_text(encoding="utf-8"))
    catalog = {"geometry": {}, "frames": {}, "shapes": dict(DIMS, **cards),
               "saved": json.loads((folder / "saved.json").read_text(encoding="utf-8")),
               "tray": json.loads((folder / "tray.json").read_text(encoding="utf-8"))}
    keys = list(hits) + list(raw["prompts"]) + list(cards)
    for name in keys:
        if name in hits:
            key = json.dumps(hits[name], sort_keys=True).encode()
            gid = sha256(key).hexdigest()[:10]
            catalog["geometry"].setdefault(gid, hits[name])

    @lru_cache(6)
    def read(name):
        w, h = cards.get(name, DIMS["page" if name in hits else "line"])
        return np.fromfile(folder / (name + ".rgba"), np.uint8).reshape(h, w, 4)

    def emit(name):
        page = name in hits
        lang, key = name.split("/")
        # Compress only against the closest semantic state of the form.
        # The first language shares its paint with the other, including
        # every antialiased edge of the glass. The longest chain is three.
        if name in cards:
            parent = ""
        elif page:
            stage = key.split("-")[-1]
            common = {"empty":"deployed", "protocol":"blank", "address":"channel",
                      "name":"blank", "missing":"channel", "audio":"image", "video":"image",
                      "variable":"channel"}.get(stage, stage)
            parent = lang + "/studio-" + common
            if stage == "image" and key.startswith("studio-"):
                parent = lang + "/studio-deployed"
        else:
            parent = lang + "/welcome"
        if name == parent:
            parent = name.replace("en/", "zh/", 1) if lang == "en" else ""
        if parent and parent not in keys:
            raise KeyError(parent)
        image = read(name)
        digest = sha256(memoryview(image)).hexdigest()
        delta = image ^ read(parent) if parent else image
        path = OUT / (name + ".png")
        path.parent.mkdir(exist_ok=True)
        Image.fromarray(delta).save(path, compress_level=6)
        restored = np.asarray(Image.open(path))
        if parent:
            restored = restored ^ read(parent)
        if not np.array_equal(image, restored):
            raise RuntimeError(name)
        ref = name if name in cards else ("page" if page else "line")
        g = sha256(json.dumps(hits[name], sort_keys=True).encode()).hexdigest()[:10] if page else ""
        return name, dict(parent=parent, kind=ref, sha256=digest, map=g)

    with ThreadPoolExecutor(max_workers=4) as pool:
        for name, entry in pool.map(emit, keys):
            catalog["frames"][name] = entry
    pen = (folder / "pen.rgba").read_bytes()
    assert len(pen) == 181 * 136 * 148 * 4
    (OUT / "cursor.rgba.z").write_bytes(zlib.compress(pen, 7))
    catalog["cursor"] = sha256(pen).hexdigest()
    catalog["routes"] = raw["cases"]
    # Preserve the exact input strings and two short, reviewed responses
    # used by the renderer. No user configuration or model logs are read.
    catalog["prompts"] = raw["prompts"]
    catalog["replies"] = raw["cards"]
    # The archived shader renders a separate close-up with pixel coverage
    # measured at full resolution. Reject old, soft-edged captures.
    icon = (folder / "tray-icon.rgba").read_bytes()
    if len(icon) != 1024 * 1024 * 4:
        raise ValueError("Reshoot the high-resolution tray icon.")
    Image.frombytes("RGBA", (1024, 1024), icon).save(OUT / "tray-icon.png")
    catalog["tray_icon"] = sha256(icon).hexdigest()
    (OUT / "frames.json").write_text(json.dumps(catalog, ensure_ascii=False, sort_keys=True,
                                              indent=2) + "\n", encoding="utf-8")
    print("Verified", len(keys), "plates and 181 pointer frames")


if __name__ == "__main__":
    ap = ArgumentParser(description=__doc__)
    ap.add_argument("folder", nargs="?", type=Path, default=ROOT / ".build/native")
    pack(ap.parse_args().folder)
