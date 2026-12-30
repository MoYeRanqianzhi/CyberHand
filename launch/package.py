"""Make a self-contained local player and optional descriptive captions.

The masters are silent of speech. These companion tracks describe what is
happening and remain off by default. Their numbers are picture frames
shared by the two releases. An edit must update only the story document.
"""
from argparse import ArgumentParser
from pathlib import Path
import json
import re

from continuity import ROOT, OUT, FRAMES, FPS, REEL, read

SOURCE=ROOT/"launch"
STORY=read(SOURCE/"story.json")


def stamp(frame,vtt):
    ms=(frame*1000+FPS//2)//FPS
    s,ms=divmod(ms,1000)
    m,s=divmod(s,60)
    h,m=divmod(m,60)
    sep="." if vtt else ","
    return f"{h:02}:{m:02}:{s:02}{sep}{ms:03}"


def wrap(line,lang):
    if lang=="zh":
        if len(line)<=21:return line
        choices=[m.end() for m in re.finditer("[，。]",line) if max(m.end(),len(line)-m.end())<=22]
        if not choices:
            choices=[i for i,c in enumerate(line) if c==" " and max(i,len(line)-i-1)<=22
                     and not line[:i].endswith(("cyberhand","GitHub","让","用"))]
        if not choices:return line
        cut=min(choices,key=lambda p:abs(p*2-len(line)))
    else:
        if len(line)<=43:return line
        # Prefer complete thought units and preserve keyboard shortcuts,
        # times, filenames and the product's command as reading units.
        choices=[i for i,c in enumerate(line) if c==" " and max(i,len(line)-i-1)<=43
                 and not line[:i].endswith(("cyberhand","8","7","the","a","an","your"))]
        if not choices:choices=[i for i,c in enumerate(line) if c==" "]
        cut=min(choices,key=lambda p:abs(p*2-len(line))-(13 if line[p-1] in ".,!?" else 0))
    return line[:cut]+"\n"+line[cut:].strip()


def tracks(dest):
    directory=dest/"Captions"
    directory.mkdir(exist_ok=True,parents=True)
    assert [n for n,_,_ in STORY["chapters"]]==[
        REEL[name] for name in ["brief","files","data","team","intro","run","review",
                                "deliver"]]+[6496,REEL["connect"],REEL["github"],REEL["wall"]]
    # The chapter menu is visible before anyone presses Play. Reserve
    # the wall's actual shape for the first full view of its silhouette.
    for term,label in zip(("光标","cursor"),STORY["chapters"][-1][1:]):
        assert term not in label.lower()
    # At 9402 the screen wall still touches both horizontal edges.
    # Leave about a second after the silhouette clears them. At 9463
    # there are 249 free pixels below it for a single line of text.
    start,_,*reveal=STORY["descriptions"][-2]
    assert start>=9463 and all("\n" not in wrap(s,l) for s,l in zip(reveal,("zh","en")))
    for index,lang in enumerate(["zh","en"]):
        for vtt in (False,True):
            result=["WEBVTT",""] if vtt else []
            previous=-1
            for i,(start,end,*lines) in enumerate(STORY["descriptions"]):
                line=lines[index]
                assert previous<start<end<=FRAMES
                assert len(line)*FPS/(end-start)<=(10,19)[index],(i,line)
                text=wrap(line,lang)
                assert max(map(len,text.splitlines()))<=(22,43)[index],text
                result+=[str(i+1),stamp(start,vtt)+" --> "+stamp(end,vtt),text,""]
                previous=end
            filename=f"CyberHand-{lang}."+("vtt" if vtt else "srt")
            (directory/filename).write_text("\n".join(result)+"\n",encoding="utf-8",newline="\n")
    print(len(STORY["descriptions"]),"cues for both languages",flush=True)


def viewer(dest):
    template=(SOURCE/"watch.html").read_text(encoding="utf-8")
    # The same semantic line breaks apply on the web and in standalone
    # files. A narrow display can still wrap a long line a second time.
    movie={**STORY,"descriptions":[[a,b,wrap(z,"zh"),wrap(e,"en")]
                                  for a,b,z,e in STORY["descriptions"]]}
    data=json.dumps(movie,ensure_ascii=False,separators=(",",":"))
    assert "</script" not in data and template.count("/*STORY*/null")==1
    (dest/"index.html").write_text(template.replace("/*STORY*/null",data),encoding="utf-8")
    print(len(STORY["chapters"]),"chapters",dest/"index.html",flush=True)


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("--dest",type=Path,default=OUT)
    args=p.parse_args()
    tracks(args.dest)
    viewer(args.dest)
