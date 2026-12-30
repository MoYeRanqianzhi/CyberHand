"""Verify both JavaScript shots with the Rust revision used for the film.

Build the unmodified CLI from the photographic archive, run the displayed
command, then test the review program in a *private copy* of the script
engine. Only the test host is synthetic. Keep both the product checkout
and the original source-test archive untouched. It is essential that these
extra test cases cannot change the count visible in the Rust shot.
"""
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import mkdtemp
from zipfile import ZipFile

from live_check import take_short
from rehearse import SITE, ROOT, CACHE, JS, write

sys.path.insert(0,str(SITE.parent))
from continuity import EDITOR_REV, read


def verify():
    work=Path(mkdtemp(dir=CACHE,prefix="script-proof-"))
    target=ROOT/".cache"/"cli-audit"
    source=work/"repo"
    with ZipFile(ROOT/".cache"/f"production-{EDITOR_REV}.zip") as z:
        assert z.comment.decode()==EDITOR_REV
        z.extractall(source)
    env=dict(os.environ,CARGO_TARGET_DIR=str(target),CARGO_NET_OFFLINE="true",
             CARGO_TERM_COLOR="never",CARGO_BUILD_JOBS="7")
    if os.name=="nt" and not shutil.which("perl"):
        directory=Path(shutil.which("git")).parents[1]/"usr"/"bin"
        if (directory/"perl.exe").exists():env["PATH"]+=os.pathsep+str(directory)
    print("Checking script sources",EDITOR_REV,work,flush=True)
    opts=["--release","--locked","--offline","-p","cyberhand-cli"]
    subprocess.run(["cargo","build",*opts,"--bin","cyberhand"],cwd=source,env=env,check=True)
    cli=target/"release"/("cyberhand.exe" if os.name=="nt" else "cyberhand")
    version=subprocess.check_output([cli,"--version"],encoding="utf-8").strip()
    print(version,flush=True)
    # Each of the four receipts must match the scene photographed on
    # the earlier build. No test code has entered this binary.
    run=take_short(cli,work)
    rows={lang:{state:read(run/(lang+"-"+state+".json"))["result"]
                for state in ("before","after")} for lang in ("zh","en")}

    # The unit test reuses the real workflow interpreter. Give it only
    # the launch receipts and fixed replies at the dispatch boundary.
    # A failure on the first stage must not trigger the second stage.
    host=source/"src"/"script.rs"
    with host.open("a",encoding="utf-8") as handle:
        handle.write('\n#[cfg(test)]\n#[path = "verify_workflow.rs"]\nmod verify_workflow;\n')
    for name in ["verify_workflow.rs","review.js"]:shutil.copyfile(SITE/name,host.parent/name)
    write(host.parent/"launch-reports.json",rows)
    cmd=["cargo","test",*opts,"--lib","launch_film_exception_review","--","--nocapture"]
    proc=subprocess.run(cmd,cwd=source,env=env,stdout=subprocess.PIPE,encoding="utf-8",timeout=1200)
    (work/"workflow.log").write_text(proc.stdout,encoding="utf-8")
    print(proc.stdout,flush=True)
    proc.check_returncode()
    lines=proc.stdout.splitlines()
    for lang in ("zh","en"):
        for case,count in [("review",2),("clean",0),("failure",1)]:
            assert f"Film test | {lang} | {case} | {count} fixture calls" in lines
    assert "1 passed; 0 failed" in proc.stdout
    hashes={f.name:sha256(f.read_bytes()).hexdigest() for f in [JS,SITE/"review.js",SITE/"verify_workflow.rs"]}
    report=dict(revision=EDITOR_REV,version=version,source_sha256=hashes,
                actual_browser=rows,workflow_test=dict(model_calls=0,fixture_cases=6,passed=True))
    write(work/"receipts.json",report)
    (CACHE/"script-proof.txt").write_text(work.name,encoding="ascii")


if __name__=="__main__":verify()
