"""Repeat the film's two measurable jobs against a newer local product.

Use a clean Git archive, an independent release build, isolated browser
profiles and a separate evidence folder. Never retouch the photographed
test count or replace the CLI that made the original shoot. A later test
suite may legitimately contain more unrelated filtered tests.
"""
from argparse import ArgumentParser
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import re
from tempfile import mkdtemp
from zipfile import ZipFile

from timeline import ROOT,CACHE,EDITOR_REV,PRODUCT,read
from developer import verify
from test_take import TEST,CHECK,SOURCE
from check_workshop import verify_shop
from workshop import DEST,WORK,digest


def confirmed():
    """Bind the second pass to the actual product, film, and delivered kits.

    Git archive can materialize CRLF in a Windows checkout. Keep both the
    byte hash of the compiled file and the hash of the unmodified Git blob.
    Prove that line endings are the only possible difference. Never include
    Cargo diagnostics, drive letters or private working directories in Proof.
    """
    folder=(CACHE/(CACHE/"rechecked.txt").read_text(encoding="ascii").strip()).resolve()
    assert folder.parent==CACHE and folder.name.startswith("product-")
    record=read(folder/"results.json")
    revision=record["revision"]
    assert re.fullmatch("[a-f0-9]{40}",revision) and record["captured"]==EDITOR_REV
    assert record["test"]==TEST and record["cli"].startswith("cyberhand "+PRODUCT)
    assert any(CHECK+" ... ok" in s for s in record["stdout"])
    assert any("1 passed; 0 failed" in s for s in record["stdout"])
    assert not any("/" in s or "\\" in s for s in record["stdout"])
    blob=lambda ref:subprocess.check_output(["git","show",ref+":"+SOURCE],cwd=ROOT)
    raw=(folder/"checkout"/SOURCE).read_bytes()
    assert sha256(raw).hexdigest()==record["pointer_sha256"]
    canonical=blob(revision)
    assert raw.replace(b"\r\n",b"\n")==canonical==blob(EDITOR_REV)
    with ZipFile(folder/"revision.zip") as archive:
        assert archive.comment.decode()==revision and archive.read(SOURCE)==raw
    for lang in ("zh","en"):
        kit=DEST/f"All-Hands-{lang}.zip"
        tested=read(WORK/(kit.stem+".json"))
        assert digest(kit)==tested["sha256"]
        assert record["shops"][lang]==tested["shop"]
        with ZipFile(kit) as z:
            previous=folder/lang
            for member in z.namelist():
                if member.startswith("shop/"):
                    assert (previous/member).read_bytes()==z.read(member)
    return dict(revision=revision,cli=record["cli"],test=TEST,stdout=record["stdout"],
                compiled_pointer_sha256=record["pointer_sha256"],
                git_pointer_sha256=sha256(canonical).hexdigest(),
                command="cyberhand run --file lamps.js",
                matches_filmed_results=["zh","en"],origins=["default","ephemeral"])


def run(rev):
    sha=subprocess.check_output(["git","rev-parse","--verify",rev+"^{commit}"],
                                 cwd=ROOT,encoding="ascii").strip()
    verify(sha)
    home=Path(mkdtemp(prefix="product-",dir=CACHE))
    source=home/"checkout"
    archive=home/"revision.zip"
    print("Retesting",sha,home,flush=True)
    # Do not modify the shared checkout, point tests to a user's profile,
    # update Cargo.lock, or reach out to a model while making this check.
    subprocess.run(["git","archive","--format=zip","--output",str(archive),sha],cwd=ROOT,check=True)
    with ZipFile(archive) as z:
        assert z.comment.decode()==sha
        z.extractall(source)
    target=CACHE/"verification-target"
    env=dict(os.environ,CARGO_TARGET_DIR=str(target),CARGO_NET_OFFLINE="true",
             CARGO_TERM_COLOR="never",CARGO_BUILD_JOBS="7",
             CYBERHAND_HOME=str(home/"test-home"))
    if os.name=="nt" and not shutil.which("perl"):
        perl=Path(shutil.which("git")).parents[1]/"usr/bin"
        if (perl/"perl.exe").is_file():env["PATH"]+=os.pathsep+str(perl)
    # Build the public target as-is. The extraction and cache are separate
    # from the local test harness used for native pointer photography.
    subprocess.run(["cargo","build","--locked","--release","--offline","-p","cyberhand-cli",
                    "--bin","cyberhand"],cwd=source,env=env,check=True)
    cli=target/"release"/("cyberhand.exe" if os.name=="nt" else "cyberhand")
    version=subprocess.check_output([cli,"--version"],encoding="utf-8",env=env).strip()
    print(version,flush=True)
    shop={}
    for lang in ("zh","en"):
        folder=home/lang
        # Unpack only the catalogue from a tested release kit. The example
        # host and script are verified again by verify_shop before use.
        kit=DEST/f"All-Hands-{lang}.zip"
        assert digest(kit)==read(CACHE/"samples"/(kit.stem+".json"))["sha256"]
        with ZipFile(kit) as z:
            for name in z.namelist():
                if name.startswith("shop/"):
                    assert (folder/name).resolve().is_relative_to(folder)
                    z.extract(name,folder)
        shop[lang]=verify_shop(cli,folder,lang)
    test=subprocess.run(TEST.split(),cwd=source,env=env,capture_output=True,
                        encoding="utf-8",timeout=1800)
    (home/"build.log").write_text(test.stderr,encoding="utf-8")
    if test.returncode:raise ValueError(test.stderr[-3000:]+test.stdout)
    print(test.stdout,flush=True)
    assert CHECK+" ... ok" in test.stdout and "1 passed; 0 failed" in test.stdout
    # Release verification is additive evidence. Never replace source.txt,
    # the original terminal footage or the shot's unmodified test fixture.
    record=dict(revision=sha,captured=EDITOR_REV,cli=version,shops=shop,test=TEST,
                pointer_sha256=digest(source/SOURCE),stdout=test.stdout.strip().splitlines())
    (home/"results.json").write_text(json.dumps(record,ensure_ascii=False,indent=2),encoding="utf-8")
    (CACHE/"rechecked.txt").write_text(home.name,encoding="ascii")


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("revision",nargs="?",default="main")
    run(p.parse_args().revision)
