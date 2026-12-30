"""Switch the local viewing directory only after the entire copy checks out.

Both paths are fixed descendants of the promo worktree. The cache retains
the entire previous folder as a recoverable sibling, including any files we
didn't generate. Never merge old player content, frames or archives into the
new distribution. Preserve the explicitly named Studies and old concept.
"""
from argparse import ArgumentParser
from pathlib import Path
import re
import shutil
from tempfile import mkdtemp

from timeline import ROOT,CACHE,OUT as RELEASE,FRAMES,read
from deliver_hands import OUT as CANDIDATE,NAMES,path
from screen_print import digest


def inventory(root):
    """Reject ambiguous paths and any edited or incomplete member."""
    manifest=root/"SHA256SUMS.txt"
    mapping={}
    for record in manifest.read_text(encoding="ascii").splitlines():
        expected,sep,name=record.partition("  ")
        if not re.fullmatch("[a-f0-9]{64}",expected) or not sep:raise ValueError(record)
        file=(root/name).resolve()
        if (not file.is_relative_to(root) or not file.is_file()
                or file.relative_to(root).as_posix()!=name or name in mapping
                or name.startswith("Studies/")):
            raise ValueError(name)
        mapping[name]=expected
    if len(mapping)<70:raise ValueError("Missing release assets")
    mapping[manifest.name]=digest(manifest)
    return mapping


def check(root,mapping):
    assert inventory(root)==mapping
    files={f.relative_to(root).as_posix() for f in root.rglob("*")
           if f.is_file() and f.relative_to(root).parts[0]!="Studies"}
    if set(mapping)!=files:raise ValueError(("Unexpected inventory",files^set(mapping)))
    for name,h in mapping.items():
        if digest(root/name)!=h:raise ValueError("Checksum mismatch "+name)
    info=read(root/"Proof/inspection.json")
    assert info["player"]["chapters"]==13
    for lang in ("zh","en"):
        reports=info["films"][lang]
        for record,w in zip(reports,NAMES,strict=True):
            name=path(lang,w).name
            assert record["file"]==name and record["width"]==w
            assert record["video"]["frames"]==FRAMES and record["sha256"]==mapping[name]
        assert mapping[f"Publish/CyberHand-0.1.0-{lang}.zip"]
        assert mapping[f"Proof/All-Hands-{lang}.zip"]
        for name in ("signups.png","signups.xlsx","launch.pptx",f"CyberHand-{lang}-chart-15s.mp4"):
            assert mapping[f"Proof/Launch/{lang}/{name}"]
    print("Verified",len(mapping),"files in",root,flush=True)


def validate_root():
    # Guard the actual resolved paths immediately before any operation
    # that can change where the film or local history is addressed.
    author=ROOT.resolve()
    expected=author/".cache"/"hands"
    for root,dest in ((CACHE,expected),(RELEASE,author/"release"),
                      (CANDIDATE,expected/"final-delivery")):
        if root.resolve()!=dest or root.is_symlink() or root.is_junction():
            raise ValueError(root)
    if not (author/"parallel/timeline.py").is_file():raise ValueError(author)


def history(stage):
    """Copy only known archival folders to the new viewing directory.

    Keep a second archive of the untouched original folder in the cache.
    Neither worktree storage nor the visible Studies bypasses verification.
    """
    if not RELEASE.exists():return
    old=RELEASE/"Studies"
    target=stage/"Studies"
    if old.is_dir():
        for f in [old,*old.rglob("*")]:
            if f.is_symlink() or f.is_junction() or not f.resolve().is_relative_to(RELEASE):
                raise ValueError(f)
        shutil.copytree(old,target)
        for f in old.rglob("*"):
            if f.is_file() and digest(f)!=digest(target/f.relative_to(old)):raise ValueError(f)
    for f in RELEASE.glob("CyberHand-Concept-*"):
        assert f.is_file() and f.resolve().parent==RELEASE
        dst=target/"Concept"/f.name
        dst.parent.mkdir(exist_ok=True,parents=True)
        if dst.exists():
            if digest(f)!=digest(dst):raise ValueError("Two different concept studies")
        else:
            shutil.copy2(f,dst)
        assert digest(f)==digest(dst)


def switch(expected):
    validate_root()
    check(CANDIDATE,expected)
    if (RELEASE/"SHA256SUMS.txt").is_file() and (
             digest(RELEASE/"SHA256SUMS.txt")==expected["SHA256SUMS.txt"]):
        check(RELEASE,expected)
        return
    # Finish and verify the copy before touching the viewer. Ordinary
    # copies keep the candidate, archive and the release independent
    # even if a viewer later edits a local description or sidecar.
    folder=Path(mkdtemp(prefix="install-",dir=CACHE)).resolve()
    stage=folder/"ready"
    backup=folder/"previous"
    shutil.copytree(CANDIDATE,stage)
    history(stage)
    check(stage,expected)
    validate_root()
    assert folder.parent==CACHE and stage.resolve().parent==folder
    assert not backup.exists() and not backup.is_symlink()
    if RELEASE.exists():
        assert RELEASE.is_dir() and RELEASE.resolve()==ROOT/"release"
        RELEASE.rename(backup)
    try:
        stage.rename(RELEASE)
    except BaseException:
        if backup.exists() and not RELEASE.exists():backup.rename(RELEASE)
        raise
    try:
        check(RELEASE,expected)
    except BaseException:
        # Quarantine the new copy rather than overwrite either folder
        # if the filesystem or a concurrent edit changed a member.
        validate_root()
        if backup.is_dir() and backup.resolve().parent==folder:
            RELEASE.rename(folder/"recheck")
            backup.rename(RELEASE)
        raise
    (CACHE/"last-install.txt").write_text(folder.name,encoding="ascii")
    print("Saved previous local version",backup,flush=True)


if __name__=="__main__":
    parser=ArgumentParser(description=__doc__)
    parser.add_argument("--install",action="store_true")
    parser.add_argument("--verify",action="store_true")
    opts=parser.parse_args()
    validate_root()
    expected=inventory(CANDIDATE)
    if opts.install:switch(expected)
    if opts.verify:check(RELEASE,expected)
    if not opts.install and not opts.verify:check(CANDIDATE,expected)
