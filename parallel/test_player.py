"""Use the product itself to play, seek and switch the local release.

A private HTTP server with a strict inventory allows browser range seeks in
multi-gigabyte files. No access to any checkout, credentials or external
website is required by the page. Keep the short benchmark trials strictly
separate from final inspection. They check the controls before long renders
are ready but cannot certify the movie or the remaining twelve chapters.
"""
from argparse import ArgumentParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import subprocess
from tempfile import mkdtemp
from threading import Thread

from timeline import REEL,ROOT,CACHE,HERE,FRAMES,FPS
from deliver_hands import OUT,NAMES,STAGE,TEST,path
from companion import tracks,viewer,STORY
from screening import Media

SCRIPT=HERE/"tests"/"check-player.js"


def inventory(dest,bench):
    if bench:
        # Read the corresponding language and resolution even during the
        # test. Its technical strip can check only the first chapter.
        tracks(dest)
        viewer(dest)
        art=OUT/"Artwork"
    else:
        art=dest/"Artwork"
        assert dest==OUT
    allow={"/index.html":dest/"index.html","/Artwork/pointer.png":art/"pointer.png"}
    if not bench:allow["/Proof/index.html"]=dest/"Proof"/"index.html"
    for lang in ("zh","en"):
        if not bench:
            # The final packer rechecks these same bytes against the ZIP.
            # Serve only the artwork during playback. The test never needs
            # to open the editable files or run a desktop Office program.
            from publish import extracts,confirmed_clip
            assets=extracts(lang)
            chart=dest/"Proof"/"Launch"/lang/"signups.png"
            assert chart in assets
            allow["/"+chart.relative_to(dest).as_posix()]=chart
            excerpt,_=confirmed_clip(lang)
            allow["/"+excerpt.relative_to(dest).as_posix()]=excerpt
            name=f"Proof/CyberHand-{lang}-details.png"
            allow["/"+name]=dest/name
            allow[f"/Proof/Koi/Twin-koi-{lang}.html"]=dest/"Proof"/"Koi"/f"Twin-koi-{lang}.html"
            # Check the offline work kit here; the browser pass never
            # needs an endpoint capable of executing or unpacking it.
            assert (dest/"Proof"/f"All-Hands-{lang}.zip").stat().st_size>0
        for ext in ("srt","vtt"):
            name=f"Captions/CyberHand-{lang}."+ext
            allow["/"+name]=dest/name
        for ext in ("png","jpg"):
            name=f"CyberHand-{lang}-cover."+ext
            allow["/Artwork/"+name]=art/name
        for width in NAMES:
            media=path(lang,width)
            trial=STAGE/f"bench-{lang}-{width}-print.mp4"
            allow["/"+media.name]=trial if bench else media
    for file in allow.values():
        assert file.is_file() and file.stat().st_size>0,file
    return allow


def screen(cli,bench):
    root=CACHE/"screening"
    root.mkdir(parents=True,exist_ok=True)
    work=Path(mkdtemp(prefix="controls-" if bench else "film-",dir=root))
    print("Screening",work,flush=True)
    with ThreadingHTTPServer(("127.0.0.1",0),Media) as server:
        server.allow=inventory(work if bench else OUT,bench)
        server.positions=set()
        thread=Thread(target=server.serve_forever,daemon=True)
        thread.start()
        args=dict(origin=f"http://127.0.0.1:{server.server_port}",
                  times=[t for t,_,_ in STORY["chapters"]],cues=len(STORY["descriptions"]),
                  pickups=dict(voice=REEL["voice"],chart=REEL["desk"]),
                  duration=len(TEST)/FPS if bench else FRAMES/FPS)
        try:
            cmd=[str(cli.resolve()),"run","--file",SCRIPT.name,"--args",json.dumps(args),
                 "--browser-session",work.name,"--browser-root",str(work)]
            env=dict(os.environ,CYBERHAND_HOME=str(work/"home"))
            job=subprocess.run(cmd,cwd=SCRIPT.parent,env=env,capture_output=True,
                               encoding="utf-8",timeout=440)
        finally:
            server.shutdown()
            thread.join()
    (work/"report.json").write_text(job.stdout,encoding="utf-8")
    if job.returncode:raise ValueError(job.stderr+" "+job.stdout)
    receipt=json.loads(job.stdout)
    assert receipt["status"]=="ok",receipt
    result=receipt["result"]
    assert [s["width"] for s in result]==[1440,820,390,320]
    visits=list(reversed([i for i,t in enumerate(args["times"]) if t/FPS<args["duration"]]))
    for item in result:
        states=item["states"]
        assert states["visited"]==visits
        assert len(states["results"])==6
        print(item["width"],"px |",len(visits),"seeks | 6 player states",flush=True)
    positions=sorted(server.positions)
    # The small sample may fit the decoder's initial read buffer. For
    # release files, jumping backward from the finale must exercise at
    # least one nonzero offset in each language.
    if not bench:
        for lang in ("zh","en"):
            assert any(start>0 and name.startswith("/CyberHand-"+lang) for name,start in positions)
    (work/"positions.json").write_text(json.dumps(positions,indent=2))
    (root/("bench.txt" if bench else "release.txt")).write_text(work.name,encoding="ascii")


if __name__=="__main__":
    p=ArgumentParser(description=__doc__)
    p.add_argument("--bench",action="store_true")
    p.add_argument("--cli",type=Path,default=ROOT/".cache/cli-audit/release/cyberhand.exe")
    a=p.parse_args()
    screen(a.cli,a.bench)
