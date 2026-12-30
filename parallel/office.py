"""Build the editable counterparts of the film's stage materials.

This is a production-only step. The release ZIP has no authoring tools,
runtime paths or links to the private working directory. Use the supplied
Node runtime and slide validation tools. Keep failures inspectable beside
the renders and only select a new set after BOTH languages have passed.
"""
from argparse import ArgumentParser
import json
from pathlib import Path
import os
import shutil
import subprocess
from tempfile import mkdtemp

from timeline import CACHE,HERE,read
from schedule import proof
from event import take,BRIEF

ROOT=CACHE/"office"


def selected():
    name=(ROOT/"selected.txt").read_text("ascii").strip()
    root=(ROOT/name).resolve()
    assert root.parent==ROOT and name.startswith("work-")
    return root/"outputs"/name


def build(dependencies,skill):
    ROOT.mkdir(parents=True,exist_ok=True)
    work=Path(mkdtemp(dir=ROOT,prefix="work-"))
    node=dependencies/"node"
    modules=node/"node_modules"
    python=dependencies/"python"/("python.exe" if os.name=="nt" else "bin/python")
    exe=node/"bin"/("node.exe" if os.name=="nt" else "node")
    for path in [modules/"@oai/artifact-tool",exe,python,skill/"container_tools/artifact_tool_utils.mjs"]:
        if not path.exists():raise FileNotFoundError(path)
    print("Authoring in",work,flush=True)
    # Resolve packages through this run's own junction. The installed
    # runtime is read-only, and the film repository has no npm dependency.
    if os.name=="nt":
        subprocess.run(["powershell.exe","-NoProfile","-NonInteractive","-Command",
            "New-Item -ItemType Junction -Path 'node_modules' -Target $env:PACKAGE_ROOT -ErrorAction Stop | Out-Null"],
            cwd=work,env=dict(os.environ,PACKAGE_ROOT=str(modules)),check=True)
    else:
        (work/"node_modules").symlink_to(modules,target_is_directory=True)
    shutil.copyfile(HERE/"office.mjs",work/"office.mjs")
    setup=dict(signups=BRIEF["signups"],schedule={l:proof(l) for l in ("zh","en")},
               exposures=[str(take(i)) for i in [149,30,99]])
    (work/"input.json").write_text(json.dumps(setup,ensure_ascii=False),encoding="utf-8")
    env=dict(os.environ,RUNTIME_PYTHON=str(python),SKILL_DIR=str(skill),
             RUNTIME_NODE_MODULES=str(modules),RUNTIME_NODE=str(exe),
             ARTIFACT_TOOL_DOCS=str(modules/"@oai/artifact-tool/docs/presentations"))
    subprocess.run([exe,"--check","office.mjs"],cwd=work,env=env,check=True)
    subprocess.run([exe,"office.mjs"],cwd=work,env=env,check=True)
    for lang in ("zh","en"):
        for filename in ("signups.xlsx","launch.pptx"):
            assert (work/"outputs"/work.name/lang/filename).is_file()
        assert read(work/lang/"verification.json")["verified"] is True
    (ROOT/"selected.txt").write_text(work.name,encoding="ascii")


if __name__=="__main__":
    parser=ArgumentParser()
    parser.add_argument("--dependencies",type=Path,required=True)
    parser.add_argument("--slides-skill",type=Path,required=True)
    args=parser.parse_args()
    build(args.dependencies.resolve(),args.slides_skill.resolve())
