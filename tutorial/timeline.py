"""Derive the cut, subtitle timing and chapter positions from each voice.

The display strings are editorial copy. Only the recording step ever sees
the pronunciation spelling. The speech detector searches near a clause
break for a natural pause so captions don't change mid-syllable.
"""
from argparse import ArgumentParser
from dataclasses import dataclass, replace
from pathlib import Path
from functools import lru_cache
from math import ceil
import hashlib
import json
import re

import numpy as np
import soundfile as sf
from scipy.signal import resample_poly

from art import width
from course import ASSETS, BUILD, LANG, chapters, signature, take

RATE = 48000
AUDIO = ASSETS / "narration"


@lru_cache(2)
def manifest(lang):
    path = AUDIO / lang / "cues.json"
    return json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {}


def raw_take(b, lang, recording=None):
    """Read a newly recorded line, leaving a small consonant-safe margin."""
    path=recording or take(b,lang)
    samples,hz=sf.read(path,dtype="float32")
    if samples.ndim!=1 or len(samples)<hz*.25 or not np.isfinite(samples).all():
        raise ValueError(f"Expected a clean mono narration recording for {path.name}")
    x=resample_poly(samples, RATE, hz)
    n=RATE//200
    cells=x[:len(x)//n*n].reshape(-1,n)
    level=np.max(np.abs(cells),axis=1)
    hits=np.flatnonzero(level > max(.00055, np.percentile(level,90)*.0085))
    if len(hits) < 5:
        raise ValueError("No sound: "+b["id"])
    return x[max(0,(hits[0]-16)*n):(hits[-1]+21)*n]


def archive_takes(selection,lang,lines=(),recordings=None,force=False):
    """Make the classroom edit reproducible without Python ML packages.

    One short Opus stream per cue makes corrections small. Decode the exact
    file destined for the release before deriving timings, including priming.
    Skip untouched lines to avoid changing random Ogg stream serial numbers.
    """
    folder=AUDIO/lang
    folder.mkdir(exist_ok=True,parents=True)
    index=manifest(lang).copy()
    groups=chapters(selection)
    keys={b["id"] for c in groups for b in c["beats"]}
    if set(lines)-keys:
        raise ValueError(f"Unknown cue selection {sorted(set(lines)-keys)}")
    changed=0
    for c in groups:
        for b in c["beats"]:
            key=b["id"]
            if lines and key not in lines:
                continue
            path=folder/(key+".opus")
            sig=signature(b,lang)
            if (not force and not recordings and index.get(key,{}).get("signature")==sig
                    and path.is_file() and index[key]["sha256"]==hashlib.sha256(path.read_bytes()).hexdigest()):
                continue
            # Custom recordings need no Torch checkout or randomized take
            # filename. They intentionally replace the selected lines.
            new=recordings/lang/(key+".wav") if recordings else None
            wave=raw_take(b,lang,new)
            tmp=path.with_suffix(".part")
            sf.write(tmp,wave,RATE,format="OGG",subtype="OPUS",compression_level=.22)
            data,hz=sf.read(tmp,dtype="float32")
            assert hz==RATE and abs(len(wave)-len(data)) < RATE*.03
            assert np.std(data)>.002 and np.isfinite(data).all()
            tmp.replace(path)
            changed+=1
            index[key]={"signature":sig,"samples":len(data),
                        "sha256":hashlib.sha256(path.read_bytes()).hexdigest()}
    (folder/"cues.json").write_text(json.dumps(index,indent=2,sort_keys=True)+"\n",encoding="utf-8")
    manifest.cache_clear()
    speech.cache_clear()
    print(lang,changed,"recordings packed",flush=True)


@lru_cache(12)
def speech(path):
    y,hz=sf.read(path,dtype="float32")
    if hz!=RATE or y.ndim!=1:
        raise ValueError(str(path))
    return y


def voice(row,lang,raw=False):
    path=AUDIO/lang/(row["id"]+".opus")
    meta=manifest(lang).get(row["id"])
    if not raw and meta and path.is_file() and meta["signature"]==signature(row,lang):
        return speech(path)
    if not raw:
        raise ValueError(f"Missing or stale {lang} recording for {row['id']}. See the recording guide.")
    return raw_take(row,lang)


def split(text,z):
    """Prefer a phrase boundary, while keeping long URLs out of narration."""
    limit=1310. if z else 1420.
    sz=42 if z else 41
    if width(text,sz,560)<limit:
        return [text]
    hints=[]
    for pos in range(1,len(text)):
        a,b=text[:pos].strip(),text[pos:].strip()
        if not a or not b:
            continue
        strong=a[-1] in "，。！？：；、,;?!:" or (a[-1]=="." and text[pos]==" ")
        # A Chinese clause may have no spaces at all. Keep the whole
        # expression, including mixed-script domain and product names,
        # unless the clause itself is wider than the subtitle well.
        if not strong and text[pos]!=" ":
            continue
        if b[0] in "，。！？：；、,;?!:.”」" or (a[-1] in "“「" or a[-1]=="." and not strong):
            continue
        wa,wb=width(a,sz,560),width(b,sz,560)
        big=max(wa,wb)
        tiny=max(0.,369.-min(wa,wb))
        bonus=(570 if a[-1] in "。！？.!?" else 410) if strong else 0
        stranded=a.split()[-1].lower() in {
            "the","a","an","your","my","for","to","on","at","and","or","of","in",
            "is","with","from","by","its","his","this","these","that","both","it",
            "chat","api","open","use","add","model","tool","code","first","last"}
        hints.append((big+2.2*max(0.,big-limit)+tiny*1.7-bonus+int(stranded)*330,pos))
    if not hints:
        return [text]
    pos=min(hints)[1]
    return split(text[:pos].strip(),z)+split(text[pos:].strip(),z)


def subtitles(cue,track):
    parts=cue.row.get("sub_"+cue.lang) or split(cue.row[cue.lang],cue.zh)
    if "".join("".join(parts).split())!="".join(cue.row[cue.lang].split()):
        raise ValueError("Subtitles changed spoken copy: "+cue.row["id"])
    length=len(track)/RATE
    # Count the duration of words instead of their spelling. An English
    # initialism has a different footprint from a run of Chinese syllables.
    def units(part):
        if cue.zh:
            latin=re.findall(r"[a-zA-Z]+",part)
            return len(re.sub(r"[a-zA-Z\s]","",part))+sum(min(4,.66*len(p)) for p in latin)
        return sum(.78+.085*len(w) for w in part.split())
    frac=np.cumsum([units(p) for p in parts])
    times=[cue.lead-.065]
    # Spelling three letters takes much longer than a three-character
    # word. The editorial marks are seconds into the trimmed voice, so
    # changing the pre-roll doesn't shift a subtitle through the final H.
    breaks=cue.row.get("breaks_"+cue.lang)
    if breaks is not None:
        if (len(breaks)+1!=len(parts) or
                not all(a<b for a,b in zip([0.,*breaks],[*breaks,length]))):
            raise ValueError("Check caption marks for "+cue.row["id"])
        times.extend(cue.lead+t for t in breaks)
    elif len(parts)>1:
        factor=RATE//100
        rms=np.sqrt(np.mean(track[:len(track)//factor*factor].reshape(-1,factor)**2,axis=1))
        level=np.convolve(rms,np.ones(8)/8,mode="same")
        for ratio in frac[:-1]/frac[-1]:
            pos=ratio*length
            center=round(pos*100)
            rad=min(66,int(length*12))
            a=max(round((times[-1]-cue.lead+.8)*100),center-rad)
            b=min(int((length-.78)*100),center+rad)
            if b>a:
                i=np.arange(a,b)
                value=(level[a:b]/(.001+np.percentile(level,80))) + .31*((i-center)/rad)**2
                pos=(a+np.argmin(value))/100
            times.append(cue.lead+pos)
    times.append(min(cue.duration-.07,cue.lead+length+.18))
    return [(float(t),float(end),s) for t,end,s in zip(times,times[1:],parts)]


@dataclass
class Cue:
    chapter: dict
    row: dict
    lang: str
    fps: int
    first: int
    frames: int
    lead: float
    seed: int
    raw: bool=False
    section_start: float=0.
    sec: float=0.
    subs: tuple=()

    @property
    def zh(self):
        return self.lang=="zh"

    @property
    def start(self):
        return self.first/self.fps

    @property
    def duration(self):
        return self.frames/self.fps

    @property
    def clock(self):
        return self.start+self.sec

    @property
    def caption(self):
        return next((v for a,b,v in self.subs if a<=self.sec<b),"")

    @property
    def letters(self):
        """Audible starts of the spelled letters in this edit, in seconds."""
        return tuple(self.lead+t for t in self.row["letters_"+self.lang])

    def at(self,secs):
        return replace(self,sec=secs)


def cut(lang,fps,selection=(),isolated=(),raw=False):
    """Always place cue edges on exact video frames, not fractional seconds."""
    result=[]
    first=0
    for chapter in chapters(selection):
        group=[]
        begin=first/fps
        for idx,r in enumerate(chapter["beats"]):
            if isolated and r["id"] not in isolated:
                continue
            pcm=voice(r,lang,raw)
            # Keep a short chapter breath for the camera dissolve. Between
            # two actions in one form, let speech resume as the nib lands.
            # Copyable commands and multi-click shots have authored holds.
            lead=r.get("lead",.345 if idx==0 else .17)
            hang=r.get("hold",.45 if idx==len(chapter["beats"])-1 else .22)
            minimum=r.get("min",0.)
            count=ceil(max(minimum,lead+len(pcm)/RATE+hang)*fps)
            cue=Cue(chapter,r,lang,fps,first,count,lead,int(hashlib.sha256(r["id"].encode()).hexdigest()[:5],16),raw)
            cue.subs=tuple(subtitles(cue,pcm))
            group.append(cue)
            first+=count
        for cue in group:
            cue.section_start=begin
            result.append(cue)
    missing = set(isolated or ()) - {c.row["id"] for c in result}
    if not result or missing:
        raise ValueError(f"No matching cuts for {sorted(missing)}")
    return result


if __name__=="__main__":
    parser=ArgumentParser(description="Pack reviewed speech. No model is loaded here.")
    parser.add_argument("--lang",nargs="+",choices=LANG,default=list(LANG))
    parser.add_argument("--chapter",nargs="+")
    parser.add_argument("--line",nargs="+",default=[])
    parser.add_argument("--recordings",type=Path,help="Import <dir>/<lang>/<cue>.wav instead of a model take")
    parser.add_argument("--force",action="store_true",help="Repack even if the input signature is unchanged")
    options=parser.parse_args()
    for lang in options.lang:
        archive_takes(options.chapter,lang,options.line,options.recordings,options.force)
