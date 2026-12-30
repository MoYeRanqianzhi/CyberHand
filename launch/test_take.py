"""Capture the exact Rust test invoked by the coding close-up.

Build in a clean, private archive. In particular this is not the edited
test tree used to obtain input snapshots. Preserve the distinction in the
filtered test count, and only display lines actually printed by Cargo.
"""
from zipfile import ZipFile
from tempfile import mkdtemp
from pathlib import Path
from hashlib import sha256
import subprocess
import json
import os
import shutil

from continuity import CACHE, ROOT, BASELINE, EDITOR_REV, original

TEST="cargo test -p cyberhand-harness --release --lib flowing_highlights"
SOURCE="crates/harness/src/pointer.rs"
CHECK="flowing_highlights_keep_a_fixed_opaque_contact_and_translucent_facets"


def verify():
    take=Path(mkdtemp(dir=CACHE,prefix="check-source-"))
    source=take/"checkout"
    archive=ROOT/".cache"/("production-"+EDITOR_REV+".zip")
    with ZipFile(archive) as bundle:
        assert bundle.comment.decode()==EDITOR_REV
        bundle.extractall(source)
    text=original(SOURCE)
    assert text==(source/SOURCE).read_text(encoding="utf-8")
    assert text.splitlines()[123].strip()=="blend([0, 0], rgba(PEARL, 1.));"
    assert CHECK in text and "assert_eq!(a.last(), b.last());" in text
    env=dict(os.environ,CARGO_TARGET_DIR=str(ROOT/".cache"/"cargo"),
             CARGO_NET_OFFLINE="true",CARGO_BUILD_JOBS="6",CARGO_TERM_COLOR="never")
    if os.name=="nt" and not shutil.which("perl"):
        tools=Path(shutil.which("git")).parents[1]/"usr"/"bin"
        if (tools/"perl.exe").exists():
            env["PATH"]+=os.pathsep+str(tools)
    proc=subprocess.run(TEST.split(),cwd=source,capture_output=True,encoding="utf-8",env=env)
    (take/"output.log").write_text(proc.stderr+"\n"+proc.stdout,encoding="utf-8")
    print(proc.stderr[-1520:],proc.stdout,flush=True)
    proc.check_returncode()
    lines=proc.stdout.strip().splitlines()
    assert any(CHECK+" ... ok" in row for row in lines)
    assert any("1 passed; 0 failed" in row for row in lines)
    data=dict(archive=EDITOR_REV,same_source_as=BASELINE,sha256=sha256(text.encode()).hexdigest(),
              command=TEST,source=SOURCE,lines=lines)
    (take/"take.json").write_text(json.dumps(data,indent=2),encoding="utf-8")
    (CACHE/"source.txt").write_text(take.name,encoding="utf-8")


if __name__=="__main__":
    verify()
