"""Collect just the on-screen facts for the editor's local proof folder.

Keep the two CLI revisions, the clean Rust test and the workflow fixture
separate. Photographic instrumentation must never change a code receipt.
Do not export any working directories, environment, desktop or session logs.
The publication ZIP contains none of this technical material.
"""
from hashlib import sha256
import json
import numpy as np

from continuity import ROOT, CACHE, NATIVE, EDITOR_REV, read, original, site
from detail import PROOF
from check_native import check
from test_take import SOURCE, TEST, CHECK
from inspect_print import digest
from mosaic import folder
from negative import receipt, read_log, fingerprint, ready


def record():
    def take(name):
        return CACHE/(CACHE/(name+".txt")).read_text(encoding="utf-8").strip()

    rust=read(take("source")/"take.json")
    assert rust["archive"]==EDITOR_REV and rust["command"]==TEST
    assert rust["sha256"]==sha256(original(SOURCE).encode()).hexdigest()
    assert any(CHECK+" ... ok" in line for line in rust["lines"])
    assert any("1 passed; 0 failed" in line for line in rust["lines"])
    review=read(take("script-proof")/"receipts.json")
    assert review["revision"]==EDITOR_REV and review["workflow_test"]["passed"]
    assert review["workflow_test"]["model_calls"]==0
    for file,h in review["source_sha256"].items():
        assert digest(ROOT/"launch"/"site"/file)==h
    captured=read(take("site")/"proof.json")
    assert captured["sources"]["check-launch.js"]==review["source_sha256"]["check-launch.js"]
    for lang,entries in review["actual_browser"].items():
        for state,row in entries.items():
            shot=read(site(lang,state=="after")/"run.json")
            assert shot["status"]=="ok" and row==shot["result"]
    review["command"]="cyberhand run --file check-launch.js"
    review["photographed_cli"]=captured["version"]
    review["version_used_for_recheck"]=review.pop("version")

    # Read the native pointer at the true hotspot for all forty frames
    # and report change across the entire tile, not the shader preview.
    def probe(i):
        return np.fromfile(NATIVE/f"probe-{i:03}.rgba",np.uint8).reshape(2048,2048,4)
    first=probe(0)
    distinct=set()
    for n in range(40):
        frame=probe(n)
        assert frame[1024,1024].tolist()==[245,255,255,255]
        distinct.add(sha256(frame).digest())
    changes=int(np.any(first!=frame,axis=2).sum())
    assert len(distinct)==40 and changes>0
    pointer=dict(physical_scale=32,sample_times_s=[0.,.65],unique_frames=len(distinct),
                 contact_rgba=first[1024,1024].tolist(),changed_pixels=changes)

    # Match the film's real negative and each monitor bank to the data
    # used by its independent check. A later retake requires a new audit.
    native=dict(baseline=read(NATIVE/"baseline.json"),before_compression=check(True))
    wall={}
    for lang in ("zh","en"):
        data=read(CACHE/"wall"/("audit-"+lang+".json"))
        for file,h in data["sha256"].items():
            assert digest(folder(lang,False)/file)==h
        log=read_log(receipt(lang,"github"),fingerprint(lang,"github"))
        assert ready(lang,data["centre"],log,True)
        wall[lang]={k:data[k] for k in ("panels","sources","layers","centre")}
    return dict(editor=native,hotspot=pointer,clean_rust_test=rust,
                scripts=review,visual_effect_monitors=wall)


if __name__=="__main__":
    proof=record()
    PROOF.mkdir(exist_ok=True,parents=True)
    out=PROOF/"takes.json"
    out.write_text(json.dumps(proof,ensure_ascii=False,indent=2)+"\n",encoding="utf-8")
    print("Checked",out,flush=True)
