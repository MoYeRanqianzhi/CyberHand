"""Recreate the sailboat with annotation commands alone.

Use --emit to print an editable batch for 'cyberhand use annotate batch -'.
Run with a CLI path and --xvfb to exercise the actual native windows. The
fixture never opens a reference bitmap or sends screen data to a model.
"""
import argparse
import json
import math
import os
from pathlib import Path
import random
import subprocess
import sys
import tempfile
import time
import uuid

from resident import connection, environment, invoke


def sailboat():
    edits = []
    rng = random.Random(41)
    layer = "paper"

    def mark(kind, points, color, **style):
        edits.append(dict(type=kind, layer=layer, color="#" + color,
                          points=[[x+40, y+24] for x, y in points], **style))

    def area(color, *points):
        mark("polygon", points, color, fill=True)

    def line(color, width, *points):
        mark("path", points, color, width=width)

    def waterline(color, x, y, length, width=2):
        mark("line", [(x, y), (x+length, y)], color, width=width)

    def text(color, x, y, value, size):
        mark("text", [(x, y)], color, text=value, size=size)

    navy, blue, sea, forest = "122f47", "26546c", "6ebcc1", "18455f"
    peach, sun, cream, paper = "ffc18d", "f65d45", "fff3d6", "fffefb"
    mark("rect", [(-40,-24),(841,545)], paper, fill=True)

    layer = "sky"
    mark("rect", [(10,10),(790,275)], peach, fill=True)
    mark("ellipse", [(483,57),(633,207)], sun, fill=True)
    for x, y, size in [(58,100,197), (371,77,92), (586,126,173), (390,161,156)]:
        area(cream, *[(x+round(a*size/100), y+round(b*size/100)) for a,b in [
            (0,0),(14,-2),(20,-7),(33,-7),(42,-13),(53,-13),(59,-9),(67,-9),
            (70,-6),(75,-6),(82,-3),(91,-2),(100,0)]])
        waterline(cream, x+round(size*.39), y+round(size*.06), round(size*.31))
    waterline(cream, 90, 116, 31)
    for x,y,w in [(450,112,26),(467,52,22),(499,100,36),(530,67,25),(578,92,19)]:
        line(navy,2,(x,y),(x+w//4,y+1),(x+w//2,y+w//5),(x+3*w//4,y-2),(x+w,y-w//7))

    layer = "ridge"
    area("de7f7b",(10,154),(53,170),(101,173),(170,204),(313,180),(367,194),
         (435,182),(484,196),(516,210),(534,212),(597,197),(640,177),(659,179),
         (707,153),(733,161),(790,138),(790,278),(10,278))
    area("a87287",(10,172),(184,211),(340,168),(406,187),(543,240),(586,225),
         (630,222),(697,215),(790,175),(790,272),(10,272))
    area("515b85",(10,180),(95,204),(147,178),(221,136),(260,90),(286,90),
         (322,132),(374,160),(394,174),(366,177),(375,183),(366,186),(408,205),
         (430,222),(521,250),(596,228),(630,215),(660,213),(699,188),(734,194),
         (790,166),(790,270),(10,270))
    area("9e7892",(273,111),(288,94),(333,135),(370,158),(394,174),(366,178),
         (377,185),(363,190),(386,205),(357,193),(374,211),(314,165),(304,161),
         (312,188),(291,159),(285,132),(269,156))
    area(cream,(192,154),(235,118),(263,89),(294,88),(335,131),(372,158),(345,149),
         (324,133),(328,149),(302,130),(295,135),(286,112),(280,127),(273,121),
         (256,150),(262,126),(251,135),(249,130),(228,154),(235,138),(213,148),(220,139))
    area(blue,(10,184),(84,209),(142,216),(169,226),(204,213),(233,207),(264,210),
         (291,221),(314,221),(361,236),(405,238),(427,246),(461,253),(547,258),
         (621,239),(689,231),(730,211),(790,207),(790,275),(10,275))

    layer = "lake"
    mark("rect", [(10,267),(790,471)], sea, fill=True)
    for i in range(32):
        x = rng.randint(12,720)
        waterline(rng.choice([cream,"4e929f","418998","f9e6bd"]),
                  x, rng.randint(280,424), rng.randint(12, min(83,785-x)))
    for i in range(48):
        # The reflection tapers and breaks apart as it approaches the boat.
        y = 270+round(i**1.17)
        span = round(55*(1-i/56))
        x = 550+rng.randint(-span,span)
        length = rng.randint(8,32) + max(0, 40-i*2)
        waterline(rng.choice([cream,"ffd7a2","ffad84","f97c5f",cream]),
                  x-length//2, y, length)
    for x,y,w in [(199,272,148),(256,280,57),(469,272,165),(491,279,122),
                  (215,378,129),(127,347,88),(40,342,37),(632,318,47)]:
        waterline(cream,x,y,w)

    layer = "shore"

    def pine(x, base, height, color):
        silhouette = [(0,-1),(.11,-.71),(.06,-.75),(.16,-.51),(.09,-.55),
                      (.21,-.32),(.12,-.37),(.23,-.13),(.03,-.15),(.03,0),
                      (-.03,0),(-.03,-.15),(-.23,-.13),(-.11,-.37),(-.21,-.32),
                      (-.08,-.55),(-.16,-.51),(-.06,-.75),(-.11,-.71)]
        area(color,*[(x+round(a*height),base+round(b*height)) for a,b in silhouette])

    for tree in [(34,239,83),(77,254,139),(122,263,91),(674,264,46),
                 (702,251,70),(734,241,52),(764,229,87)]:
        pine(*tree,navy)
    area(navy,(10,227),(27,233),(63,237),(99,254),(147,264),(169,264),(204,275),
         (229,277),(269,289),(10,291))
    area(navy,(610,277),(655,261),(688,251),(713,242),(755,233),(790,215),(790,278))
    for x,y,w in [(17,296,71),(37,307,70),(56,301,111),(103,292,106),
                  (124,296,103),(151,303,66),(735,283,48),(757,290,31)]:
        waterline(blue,x,y,w)
    area(blue,(10,362),(53,411),(67,391),(93,399),(122,420),(177,435),(241,470),(10,470))
    area(blue,(590,470),(625,448),(666,438),(686,423),(715,422),(750,391),(790,373),(790,470))
    area(navy,(10,362),(32,369),(53,411),(65,402),(86,405),(113,427),
         (90,383),(117,411),(101,368),(123,402),(128,357),(129,406),(153,377),
         (137,411),(168,395),(141,419),(165,422),(184,430),(200,451),(226,452),(249,470),(10,470))
    area(navy,(584,470),(606,453),(648,446),(654,441),(677,440),(705,422),(719,425),
         (727,407),(710,371),(739,400),(738,355),(748,396),(769,357),(758,390),(790,373),(790,470))

    layer = "sails"
    for i in range(27):
        y = 377+i+round(i*i/60)
        width = rng.randint(7, max(12,93-i*3))
        waterline(rng.choice([blue,navy,cream,"418998",sun]), 399+rng.randint(-52,52)-width//2, y, width)
    line(navy,4,(410,174),(410,358))
    line(navy,1,(306,352),(407,193),(490,347))
    area(peach,(310,349),(345,281),(405,204),(403,341),(365,342))
    area(cream,(310,349),(339,292),(360,265),(405,204),(393,292),(382,329),(361,333))
    area(sun,(416,221),(487,345),(453,341),(416,340),(425,314),(428,287),(427,263))
    waterline(cream,428,293,28,3)
    waterline(cream,427,300,33,3)
    area(navy,(306,354),(362,347),(413,346),(475,352),(500,347),(487,363),
         (467,375),(331,375),(311,360))
    line(cream,2,(320,361),(354,365),(438,365),(475,361))
    waterline(sun,337,370,129,2)
    for x,w in [(330,19),(377,5),(388,4),(450,23)]:
        waterline(cream,x,354,w)

    # Cover the four corners with the paper color. The silhouette and the
    # whole illustration are vectors. No source image is loaded or pasted.
    layer = "trim"
    for cx,cy,sx,sy in [(135,86,-1,-1),(665,86,1,-1),(135,393,-1,1),(665,393,1,1)]:
        arc = [(cx+sx*round(125*math.cos(i*math.pi/48)),
                cy+sy*round(77*math.sin(i*math.pi/48))) for i in range(25)]
        area(paper,(cx+sx*127,cy+sy*80),(cx+sx*127,cy),*arc,(cx,cy+sy*80))
    layer = "labels"
    text(navy,19,482,"Last light",36)
    text("487783",21,519,"A lake in the evening",16)
    for x,label,tip in [(329,"Main sail",(374,276)),(543,"Sun path",(564,299))]:
        mark("badge",[(x,494)],navy,text="1" if x==329 else "2",size=19)
        text(navy,x+37,495,label,22)
        mark("arrow",[(x+14,486),tip],navy,width=2)
    assert len(edits) <= 256
    return edits

def exercise(binary, env, output):
    from PIL import Image
    # Compare an independent X root observer with the drawing's own
    # service. Neither should lose ink or paint translucent marks twice.
    def crop(x, y, w, h, raw=True):
        args = ["--once"] if raw else []
        shot = invoke(binary, env, *args, "--no-cursor", "screenshot", "--region",
                      str(x), str(y), str(w), str(h))
        return Path(shot["path"])

    assert not invoke(binary, env, "daemon", "status")["running"]
    assert invoke(binary, env, "annotate", "overview")["data"]["isolations"] == []
    assert not invoke(binary, env, "daemon", "status")["running"]
    pointer = invoke(binary, env, "pointer")["data"]
    topleft = (40, 30)
    edits = sailboat()
    for edit in edits:
        for p in edit["points"]:
            p[0] += topleft[0]
            p[1] += topleft[1]
    try:
        result = subprocess.run([binary, "use", "annotate", "batch", "-"],
                                input=json.dumps(edits).encode(), capture_output=True,
                                timeout=25, env=env)
        data = json.loads(result.stdout)
        assert result.returncode == 0 and data["execution"] == "daemon", data
        assert len(data["data"]["results"]) == len(edits) and data["data"]["visible"]
        session = data["session"]
        # Recovery should not depend on keeping a UUID from an earlier
        # terminal. Global controls cannot be embedded in an edit batch.
        def manage(op):
            return invoke(binary, env, "annotate", op)["data"]

        assert manage("overview")["isolations"][0]["isolation"] == session
        invoke(binary, env, "--session", session, "annotate", "stash-all", fail=True)
        invoke(binary, env, "annotate", "batch", '[{"type":"stash-all"}]', fail=True)
        assert manage("stash-all")["stashed"] == 1
        assert manage("overview")["isolations"][0]["can_restore"]
        assert manage("restore-all")["restored"] == 1
        invoke(binary, env, "annotate", "restore-all", fail=True)

        def apply(*args, fail=False):
            return invoke(binary, env, "--session", session, "annotate", *args, fail=fail)["status"]

        def pixel(path, x, y, expected):
            with Image.open(path) as image:
                value = image.getpixel((x, y))
                assert max(abs(a-b) for a,b in zip(value,expected)) < 12, (value,expected)

        frame = crop(*topleft,880,568)
        pixel(frame,580,170,(246,93,69))
        pixel(frame,360,450,(110,188,193))
        if output is not None:
            with open(output,"xb") as destination:
                destination.write(frame.read_bytes())
        # Isolate the region test from the artwork. Reuse a real crop as an
        # image. It must stay valid after move, undo and safety restoration.
        source = crop(595,142,90,76)
        apply("image", str(source), "985", "155", "--scale", "2", "--layer", "magnifier")
        enlarged = crop(985,155,180,152)
        pixel(enlarged,90,94,(246,93,69))
        apply("move", "0", "195", "--layer", "magnifier")
        pixel(crop(985,350,180,152),90,94,(246,93,69))
        apply("undo")
        apply("stash")
        apply("restore")
        pixel(crop(985,155,180,152),90,94,(246,93,69))
        apply("remove-layer","magnifier")
        apply("hide","sky")
        assert crop(*topleft,880,568).read_bytes() != frame.read_bytes()
        apply("show","sky")
        assert crop(*topleft,880,568).read_bytes() == frame.read_bytes()
        assert crop(*topleft,880,568,raw=False).read_bytes() == frame.read_bytes()
        apply("copy","1","2","--layer","sails","--to-layer","trial")
        apply("move","3000","3","--layer","trial",fail=True)
        apply("undo")
        assert crop(*topleft,880,568).read_bytes() == frame.read_bytes()
        with connection(binary, env) as send:
            def edit(*args):
                outcome = send("--session",session,"annotate",*args)
                assert outcome["status"] == "ok", outcome
                return outcome["data"]
            laser = edit("laser","100","110","300","130","400","400","--duration-ms","260")
            assert laser["visible"]
            time.sleep(.36)
            assert "laser" not in json.dumps(edit("list"))
            edit("clear")
        # An undo history is still addressable by session, but does not
        # count as a drawing in the shared overview.
        assert manage("overview")["isolations"] == []
        apply("undo")
        assert manage("overview")["isolations"][0]["isolation"] == session
        apply("redo")
        assert manage("overview")["isolations"] == []
        assert invoke(binary,env,"pointer")["data"] == pointer
        print(f"Rendered {len(edits)} marks, restored layers and checked a 2x screenshot pin")
    finally:
        invoke(binary, env, "daemon", "stop")


def exercise_harness(binary, app, env):
    """Run the actual background host. All UI input stays on a private X server."""
    from PIL import Image
    from harness import Xvfb, until

    home = Path(env["CYBERHAND_HOME"])
    env = dict(env, HOME=str(home), XDG_CACHE_HOME=str(home))
    desk = Xvfb()
    settings = home / "app.jsonc"
    settings.write_text('// retain comment\n{"glass_cursor":false}')

    def control(*args, starting=False):
        result = subprocess.run([app, *args], env=env, capture_output=True, timeout=12)
        reply = json.loads(result.stdout)
        if starting and reply.get("error") == "not_running":
            return None
        assert result.returncode == 0 and reply["status"] == "ok", (args, reply)
        return reply

    assert control("status", starting=True) is None
    parent = subprocess.Popen([app, "--background"], env=env)
    try:
        state = until(lambda: control("status", starting=True), "Harness did not start")
        assert state["pid"] == parent.pid and state["glass_annotations"] and not state["glass_cursor"]
        assert not control("glass-annotations", "off", "--temporary")["glass_annotations"]
        assert "glass_annotations" not in settings.read_text()
        assert control("reload")["glass_annotations"]
        assert not control("glass-annotations", "off")["glass_annotations"]
        assert not control("reload")["glass_annotations"]
        assert "// retain comment" in settings.read_text()
        assert control("glass-annotations", "on")["glass_annotations"]

        def draw(*args):
            return control("annotate", *args)["data"]

        pin = control("new")["pinned_session"]
        other = str(uuid.uuid4())
        first = draw("rect", "50", "55", "135", "110", "--fill", "--color", "#d2608b")
        assert first["isolation"] == pin
        copy = draw("copy", "100", "0", "--id", first["results"][0]["id"])
        assert copy["results"][0]["strokes"][0]["id"] != first["results"][0]["id"]
        draw("--session", other, "badge", "270", "45", "--text", "1")
        assert {s["isolation"] for s in draw("overview")["isolations"]} == {pin, other}
        source = home / "pin.png"
        Image.new("RGB", (80, 60), (25, 210, 52)).save(source)
        image = draw("image", str(source), "350", "40", "--scale", "2")
        assert image["results"][0]["size"] == [160, 120]

        def pixel():
            shot = invoke(binary, env, "--once", "--no-cursor", "screenshot", "--region",
                          "360", "60", "48", "48")
            with Image.open(shot["path"]) as capture:
                return capture.getpixel((24,24))

        original = pixel()
        assert max(abs(a-b) for a,b in zip(original,(25,210,52))) < 8, original
        assert draw("stash-all")["stashed"] == 2 and pixel() != original
        assert draw("restore-all")["restored"] == 2 and pixel() == original
        control("force-stop")
        until(lambda: draw("list")["saved"] == 1, "safety stop did not stash drawings")
        assert pixel() != original
        # A keyboard user must also be able to recover an interrupted child
        # without knowing either conversation ID or selecting a model.
        control("focus")
        until(lambda: desk.focused(parent.pid, "CyberHand Harness"), "editor did not receive focus")
        for word, value in [("text", "/annotations"), ("press", "enter"), ("press", "enter")]:
            assert desk.focused(parent.pid, "CyberHand Harness")
            invoke(binary, env, "--once", "--no-cursor", word, value)
            time.sleep(.25)
        until(lambda: draw("list")["saved"] == 0, "menu did not restore drawing")
        assert pixel() == original and draw("--session", other, "list")["saved"] == 0

        def keys(*names):
            for name in names:
                assert desk.focused(parent.pid, "CyberHand Harness")
                invoke(binary, env, "--once", "--no-cursor", "press", name)
                time.sleep(.16)

        # The overview keeps the pin first after the global action. Open
        # its layer and the newest mark, then cancel by default on Enter.
        keys("down", "right", "right", "down", "down", "down", "right", "enter")
        assert pixel() == original
        keys("down", "down", "down", "enter", "down", "enter")
        until(lambda: pixel() != original, "menu did not delete the image")
        assert [s["id"] for s in draw("list")["layers"][0]["strokes"]] == [
            first["results"][0]["id"], copy["results"][0]["strokes"][0]["id"]]
        keys("left", "down", "enter")
        until(lambda: pixel() == original, "undo did not restore the image")

        # Delete the only mark in the other session. The overview forgets
        # the empty drawing immediately, but the active page retains Undo.
        keys("left", "up", "enter", "enter", "up", "right", "down", "enter")
        until(lambda: [s["isolation"] for s in draw("overview")["isolations"]] == [pin],
              "empty drawing stayed in the overview")
        assert pixel() == original
        keys("enter")
        until(lambda: len(draw("overview")["isolations"]) == 2, "missing undo after the last mark")
        draw("clear")
        draw("--session", other, "clear")
        assert not draw("overview")["isolations"]
        print("Harness restored two drawings, deleted individual marks and undid the last deletion")
    finally:
        if parent.poll() is None and control("status", starting=True):
            control("quit")
        assert parent.wait(timeout=10) == 0
        desk.lib.XCloseDisplay(desk.display)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path)
    parser.add_argument("--emit", action="store_true")
    parser.add_argument("--xvfb", action="store_true")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--harness", type=Path, help="also check a private Harness with a private D-Bus")
    args = parser.parse_args()
    if args.emit:
        print(json.dumps(sailboat(), separators=(",", ":")))
        return
    if (not __debug__ or not args.xvfb or not args.binary or sys.platform != "linux"
            or "xvfb-run." not in os.environ.get("XAUTHORITY", "")):
        parser.error("use a private 1280x800 Xvfb, or pass --emit")
    with tempfile.TemporaryDirectory(prefix="cyberhand-annotations-") as name:
        exercise(str(args.binary.resolve()), environment(Path(name)), args.output)
        if args.harness:
            exercise_harness(str(args.binary.resolve()), str(args.harness.resolve()), environment(Path(name)))


if __name__ == "__main__":
    main()
