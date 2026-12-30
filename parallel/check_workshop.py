"""Exercise the two distributed work kits after extracting them from ZIP.

Use the same script as the film, with no photographs or model required in
this pass. A fresh temporary directory, instance, origin and session prove
that the portable product pages do not depend on a checkout or the first
shoot. Inspect the slide presentation through CyberHand's browser as well.
"""
from argparse import ArgumentParser
from contextlib import contextmanager
import csv
from http.server import ThreadingHTTPServer
from importlib.util import spec_from_file_location,module_from_spec
import json
import os
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from zipfile import ZipFile

from timeline import ROOT,HERE,read
from workshop import DEST,WORK,SHOP,catalog,BRIEF,digest
from shopping import COMMAND
from screening import Media
from check_office import verify as verify_office
from event import art
from PIL import Image,ImageChops


@contextmanager
def running(server):
    with server:
        thread=Thread(target=server.serve_forever,daemon=True)
        thread.start()
        try:
            yield "http://127.0.0.1:"+str(server.server_port)
        finally:
            server.shutdown()
            thread.join()


def execute(cli,folder,script,origin,lang):
    session="-".join([folder.name,lang,script.stem])
    cmd=[str(cli),"run","--file",script.name,"--args",json.dumps(dict(origin=origin,lang=lang)),
         "--browser-session",session,"--browser-root",str(folder)]
    job=subprocess.run(cmd,cwd=script.parent,capture_output=True,encoding="utf-8",
            env=dict(os.environ,CYBERHAND_HOME=str(folder/"home")),timeout=380)
    if job.returncode:raise RuntimeError(job.stderr+job.stdout)
    result=json.loads(job.stdout)
    assert result["status"]=="ok",result
    return result["result"]


def verify_shop(cli,folder,lang):
    site=folder/"shop"
    # Only load our own byte-identical server after the archive inspection.
    assert digest(site/"serve.py")==digest(HERE/"shop/serve.py")
    assert digest(site/"lamps.js")==read(SHOP/"source.json")["files"]["lamps.js"]
    spec=spec_from_file_location("serve",site/"serve.py")
    module=module_from_spec(spec)
    spec.loader.exec_module(module)
    with running(module.server(0)) as origin:
        actual=execute(cli,folder,site/"lamps.js",origin,lang)
    # Repeat exactly what the audience reads. Bind the matching default
    # port ourselves before launching the CLI. An occupied port fails this
    # test instead of sending the script to an unknown loopback server.
    assert COMMAND=="cyberhand run --file lamps.js"
    with running(module.server()) as origin:
        assert origin=="http://127.0.0.1:49327"
        env=dict(os.environ,CYBERHAND_HOME=str(folder/"short-home"))
        env["PATH"]=str(cli.parent)+os.pathsep+env.get("PATH","")
        run=subprocess.run(COMMAND.split(),executable=str(cli),cwd=site,
             capture_output=True,encoding="utf-8",timeout=380,env=env)
        if run.returncode:raise RuntimeError(run.stderr+run.stdout)
        short=json.loads(run.stdout)
        assert short["status"]=="ok" and short["result"]==actual
        print(lang,COMMAND,"matched at the default origin",flush=True)
    old=read(site/"result/lamps.json")
    assert actual==old["result"]==catalog.expected(lang)
    with (site/"result/quotes.csv").open(encoding="utf-8-sig",newline="") as file:
        rows=list(csv.reader(file))
    assert len(rows)==1+len(actual["quotes"])
    for row,book in zip(rows[1:],actual["quotes"],strict=True):
        assert row[:2]==[book["sku"],book["name"]]
        assert [int(v) for v in row[2:-1]]==[40,book["unit"],book["shipping"],book["total"]]
        assert row[-1]==catalog.DAYS[lang][book["day"]-1]
    print(lang,"shop",actual["checked"],[r["total"] for r in actual["quotes"]],flush=True)
    return actual


def verify_show(cli,folder,lang):
    room=folder/"launch"
    with (room/"signups.csv").open(encoding="utf-8-sig",newline="") as file:
        rows=list(csv.reader(file))[1:]
    assert [int(row[2]) for row in rows]==BRIEF["signups"]
    assert sum(int(row[1]) for row in rows)==2480
    assert rows[0][0]=="06:00" and rows[-1][0]=="17:00"
    assert (room/"brief.txt").read_text(encoding="utf-8").strip()==BRIEF[lang]["recording"]
    # A working slide advance alone could show a stale chart. Check every
    # pixel of the 4x slide against the current growth artwork in addition
    # to exercising the browser, CSV and both editable files.
    with Image.open(room/"03.png") as final:
        reference=art(lang,2).im
        assert reference.size==final.size==(4416,2484)
        assert ImageChops.difference(final.convert("RGB"),reference.convert("RGB")).getbbox() is None
    office=verify_office(room,lang,rows)
    media=ThreadingHTTPServer(("127.0.0.1",0),Media)
    media.allow={"/"+f.name:f for f in room.iterdir()
                 if f.suffix in (".png",".mp4",".html")}
    media.positions=set()
    with running(media) as origin:
        result=execute(cli,folder,HERE/"tests/check-show.js",origin,lang)
    assert result["sequence"]==[1,2,3,4,1] and result["frames"]>0
    print(lang,"show",result,flush=True)
    result.update(office=office,artwork_sha256=digest(room/"03.png"))
    return result


def test(cli,lang,catalogue_only):
    path=(WORK/f"shop-{lang}.zip" if catalogue_only else DEST/f"All-Hands-{lang}.zip")
    with TemporaryDirectory(dir=WORK,prefix="replay-") as temp:
        folder=Path(temp)
        with ZipFile(path) as package:
            members=package.namelist()
            assert len(set(members))==len(members)
            for name in members:
                assert re.fullmatch(r"[\w./-]+",name)
                assert (folder/name).resolve().is_relative_to(folder)
                assert not name.startswith("/") and ".." not in name
            package.extractall(folder)
        evidence={"sha256":digest(path),"entries":len(members),"command":COMMAND,
                  "shop":verify_shop(cli,folder,lang)}
        if not catalogue_only:
            evidence["slides"]=verify_show(cli,folder,lang)
            for item in ("studio/Twin-koi-"+lang+".html","rust/test.txt","README.md"):
                assert (folder/item).is_file()
            assert digest(folder/"studio"/f"Twin-koi-{lang}.html")==digest(
                   DEST/"Koi"/f"Twin-koi-{lang}.html")
        (WORK/(path.stem+".json")).write_text(json.dumps(evidence,ensure_ascii=False,indent=2),
                                               encoding="utf-8")


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("--cli",type=Path,default=ROOT/".cache/cli-audit/release/cyberhand.exe")
    p.add_argument("--shop",action="store_true")
    args=p.parse_args()
    for lang in ("zh","en"):test(args.cli.resolve(),lang,args.shop)
