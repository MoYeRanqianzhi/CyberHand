"""Capture editor takes and cursor masters from the unmodified UI painters.

Everything lives in a pinned export. These tests provide file names, local
keystrokes, a premultiplied readback destination and a studio backdrop. The
actual painters, text shaping, hit coordinates and input actions are the
ones compiled into the product. No real model account or desktop required.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

from PIL import Image

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(ROOT / "study"))
import native
from continuity import EDITOR_REV, NATIVE

OUT = NATIVE
# Keep the source and outputs of the original stills intact. The later
# update contains both native activation effects in the glass shader.
native.REV = EDITOR_REV
native.SOURCE = native.CACHE / ("source-"+native.REV)
CURSORS = "crates/computer-use/src/cursor/render.rs"
BRIEF = json.loads((ROOT/"study"/"brief.json").read_text(encoding="utf-8"))
# Descriptive names for the ten tasks, in native palette order. A second
# copy without a badge permits more hands to fit on the distant monitors.
ROLES = [
    ("slides","演示稿","Slides",0x2563eb), ("film","剪辑","Edit",0xc2410c),
    ("data","数据","Data",0x007963), ("web","网页","Web",0x8743d2),
    ("copy","字幕","Titles",0xc52b65), ("mix","混音","Mix",0x007b9d),
    ("light","调色","Color",0x986300), ("code","代码","Code",0x4656ae),
    ("check","复核","Review",0x498023), ("invite","邀请函","Invites",0xaf3542),
]


def cues():
    """Frame numbers are local to each shot. A completed CJK composition
    lands as one phrase. Spaces in the English pass travel with their word.
    The receipt chip in the second prompt is an explicit handoff to Harness.
    """
    for lang in ("zh","en"):
        zh = lang == "zh"
        for key, count, start, stop, submit, words, attachment in [
            ("lead", 338, 29, 212, 302,
             "发布会|改到|晚上|八点|，|更新|资料|，|剪好|开场片|。" if zh else
             "We |go |live |at |8 |PM. |Update |the |slides |and |video.", None),
            ("review", 225, 47, 119, 192,
             "只让|另一位|复核|冲突项|。" if zh else "Get |a |second |review |on |conflicts.", "run.json"),
            ("fix", 196, 17, 103, 164,
             "只改|手机|底栏|，|再查|一次|。" if zh else
             "Fix |the |mobile |footer |and |check |again.",None),
            ("go", 131, 14, 64, 106,
             "都对了|，|可以|开场|。" if zh else "All |set. |Start |the |show.",None),
            ("build", 142, 12, 78, 119,
             "检查|光标|尖端|，|补个|回归测试|。" if zh else
             "Add |a |test |for |the |pointer |tip.",None),
        ]:
            parts = words.split("|")
            if key in ("lead","fix"):
                assert "".join(parts)==BRIEF[lang]["prompt" if key=="lead" else "change"]
            frames = [{} for _ in range(count)]
            if attachment:
                frames[15]["attach"] = attachment
                # A mode selected through the tray/IPC can light up on the
                # next visible frame. Do not replay it when reopening input.
                frames[21]["ultrahand"] = True
            if key=="fix":
                # The second instruction has two steps. Follow the edit
                # through the next check on a supported model. Use the
                # actual one-shot rim, separately from the review sweeps.
                frames[28]["persistent"] = True
            # The finger accelerates through each group of English letters.
            for i, part in enumerate(parts):
                offset = start+(stop-start)*i/(len(parts)-1)
                for j, char in enumerate([part] if zh else list(part)):
                    frame = round(offset + j*min(2.,(stop-start)/((len(parts)-1)*len(part))))
                    frames[frame]["type"] = frames[frame].get("type","")+char
            frames[submit]["activate"] = "Send"
            yield dict(name=lang+"-"+key, frames=frames, cards=int(bool(attachment)))


def roles():
    for key, zh, en, color in ROLES:
        for lang, text in [("zh",zh),("en",en),("bare","")]:
            for pulse in [False,True]:
                yield dict(name=f"{lang}-{key}-{int(pulse)}",role=text,color=color,pulse=pulse)


def save(name, data):
    (OUT/name).write_text(json.dumps(data,ensure_ascii=False,indent=2),encoding="utf-8")


def prepare():
    OUT.mkdir(parents=True,exist_ok=True)
    save("keys.json",list(cues()))
    save("roles.json",list(roles()))
    # Same area of the same physical background as the approved study.
    with Image.open(ROOT/".cache"/"optics"/"desk-print.png") as desk:
        assert desk.size==(3840,2160)
        crop = desk.crop((360,802,3480,1442)).convert("RGBA")
        (OUT/"desktop.bgra").write_bytes(crop.tobytes("raw","BGRA"))
    native.install()
    for hook, extra in [(native.HOOK,"native_editor.rs"), (CURSORS,"native_pointer.rs")]:
        with (native.SOURCE/hook).open("ab") as output:
            output.write(b"\n"+(HERE/extra).read_bytes())
    target = (native.SOURCE/CURSORS).with_name("film_painter.rs")
    painter = native.SOURCE/"crates/harness/src/pointer.rs"
    target.write_bytes(painter.read_bytes()+b"\nuse crate as cyberhand_computer_use;\n")
    save("baseline.json",dict(revision=native.REV, scale=5, rect=[360,802,3480,1442]))


def shoot(cursor_only, editor_only):
    prepare()
    env = dict(os.environ, CH_FILM_DIR=str(OUT), CARGO_TARGET_DIR=str(native.CACHE/"cargo"))
    if os.name=="nt" and not shutil.which("perl"):
        tools=Path(shutil.which("git")).parents[1]/"usr"/"bin"
        if (tools/"perl.exe").exists():
            env["PATH"] += os.pathsep+str(tools)
    for package, test, skip in [
        ("cyberhand-computer-use","cursor::render::film_cursors",editor_only),
        ("cyberhand-harness","render::tests::film_editor",cursor_only),
    ]:
        if skip:
            continue
        subprocess.run(["cargo","test","--offline","--locked","-j","8","-p",package,
                        "--lib",test,"--","--exact","--ignored","--nocapture"],
                       cwd=native.SOURCE,env=env,check=True)
    check(cursor_only,editor_only)


def check(cursor_only=False, editor_only=False):
    if not cursor_only:
        actions = json.loads((OUT/"actions.json").read_text(encoding="utf-8"))
        for take, data in zip(cues(),actions,strict=True):
            assert data["shot"] == take["name"]
            assert [act for _,act in data["actions"]]==["Voice","Send","Stop"]
            assert data["cards"] == take["cards"]
            modes=[key for f in take["frames"] for key in ("ultrahand","persistent") if f.get(key)]
            assert len(modes)<=1 and data["light_frames"]==69*len(modes)
            for frame in range(len(take["frames"])):
                assert (OUT/take["name"]/f"{frame:04}.rgba").stat().st_size==3120*640*4
    if not editor_only:
        labels = json.loads((OUT/"labels.json").read_text(encoding="utf-8"))
        for role in roles():
            key=role["name"]
            w,h=labels[key]["size"]
            assert (OUT/f"{key}.rgba").stat().st_size==w*h*4
        for i in range(303):
            assert (OUT/f"tip-{i:03}.rgba").stat().st_size==512**2*4
        for i in range(40):
            pixels=(OUT/f"probe-{i:03}.rgba").read_bytes()
            assert len(pixels)==2048**2*4
            start=(2048*1024+1024)*4
            assert pixels[start:start+4]==bytes((245,255,255,255))


if __name__=="__main__":
    parser=argparse.ArgumentParser()
    option=parser.add_mutually_exclusive_group()
    option.add_argument("--cursors",action="store_true")
    option.add_argument("--editor",action="store_true")
    option.add_argument("--verify",action="store_true")
    opts=parser.parse_args()
    if opts.verify:
        check()
    else:
        shoot(opts.cursors,opts.editor)
