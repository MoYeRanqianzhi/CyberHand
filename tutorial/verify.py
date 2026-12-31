"""Offline quality checks for lesson sources, student materials and MP4s.

Run the source pass before a render. The final pass decodes each video in
order, comparing the shot, subtitle and speech against the same cue. Reports
and contact sheets go into .build and never appear in the student edition.
"""
from argparse import ArgumentParser
from hashlib import sha256, file_digest
from pathlib import Path
import json
import math
import re
import zlib

import av
import numpy as np
from PIL import Image, ImageDraw
from scipy.signal import resample_poly
import skia as sk

import art
from course import ASSETS, BUILD, CATALOG, LANG, RELEASE, signature, spoken, terms
from examples import DEMO, VARIABLE, files, models, selection
from export import BASE, navigation, subtitles
from film import draw, expose, groups, index
from ink import timings
from providers import CAPS, key
from stage import Camera
from guidebook import (AUTO_UNIX, AUTO_WIN, CARGO_ALIASES, CARGO_INSTALL, CARGO_SETUP, CARGO_TOOLS,
                       CLOUD_ID, FALLBACK, GET_UNIX, GET_WIN, GO_KEY, LOCAL_ID, NPM, OBSERVED,
                       RESULTS, SAMPLE_VERSION, UNIX, WIN, terminal_receipt)
from mix import METER, vocal
from notes import PROMPTS, agent_call, docs
from timeline import AUDIO, RATE, cut, manifest, voice

CHECKS = BUILD / "checks"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8"))


def sha(path):
    with path.open("rb") as f:
        return file_digest(f,"sha256").hexdigest()


def native():
    frames = art.info()["frames"]
    shapes = art.info()["shapes"]
    # Keeping an unreferenced old form in the source kit can mislead the
    # next editor even if the new movies never display it.
    directory = ASSETS / "native"
    images = {file.relative_to(directory).as_posix() for file in directory.rglob("*.png")}
    require(images == {name + ".png" for name in frames} | {"tray-icon.png"},
            "Check for missing or obsolete native PNGs")
    for name, spec in frames.items():
        # Reconstruct real premultiplied pixels, not the PNG difference.
        # Validate parent edges too so repainting a similar form does not
        # quietly corrupt any other provider.
        visited = set()
        key = name
        while key:
            require(key not in visited, "Cyclic native reference at " + key)
            visited.add(key)
            key = frames[key]["parent"]
        px = art.base_pixels(name)
        w,h = shapes[spec["kind"]]
        require(px.shape == (h,w,4), "Plate dimensions changed: " + name)
        require(sha256(memoryview(px)).hexdigest() == spec["sha256"], "Plate data changed: " + name)
        if spec["map"]:
            require(bool(art.info()["geometry"][spec["map"]]), "No live hit boxes on " + name)
    pens = zlib.decompress((ASSETS/"native/cursor.rgba.z").read_bytes())
    require(len(pens)==181*136*148*4 and sha256(pens).hexdigest()==art.info()["cursor"],
            "The native cursor strip is incomplete")
    routes = {row["id"]:row for row in art.info()["routes"]}
    # Adding a source link does not affect pixels. Changing the model ID,
    # protocol or base URL does, and needs a fresh native take.
    require(routes.keys() == CATALOG.keys(), "Missing or obsolete provider in the capture")
    for name,route in CATALOG.items():
        for attr in ("id","base","api","model","auth","session_header","input","output","tools"):
            require(routes[name].get(attr)==route.get(attr), f"Reshoot {name}: changed {attr}")
        require(route["input"][0]=="text" and len(set(route["input"]))==len(route["input"])
                and route["output"]==["text"] and route["tools"] is True,
                "The demonstration requires text and tools: "+name)
        for lang in LANG:
            key = f"{lang}/{name}"
            # A recorded selection is trusted only after the app has
            # opened and resolved its saved catalogue a second time.
            saved = art.info()["saved"][key]
            require(saved == {"selection":selection(name), **{k:route[k] for k in
                    ("input","output","tools","api")}}, "Saved model differs: "+key)
            previous = "deployed"
            for mode in route["input"][1:]:
                before,after = key+"-"+previous,key+"-"+mode
                require(before in frames and after in frames and
                        frames[before]["sha256"]!=frames[after]["sha256"], "Missing checkbox change: "+after)
                field = f'Toggle("input", "{mode}")'
                require(field in art.info()["geometry"][frames[before]["map"]],
                        "No live control in "+before+": "+mode)
                previous=mode
            require(all(key+"-"+part in frames for part in ("added","active")), "Missing saved or selected card")
    with Image.open(ASSETS/"native/tray-icon.png") as icon:
        require(icon.size==(1024,1024) and sha256(icon.tobytes()).hexdigest()==art.info()["tray_icon"],
                "Tray lens is missing")
    for lang in LANG:
        for state in ("show","settings","model","reload","back","manage","preferences"):
            key=f"{lang}/tray-{state}"
            require(key in frames and key in art.info()["tray"], "Missing native tray shot: "+key)
    require(CLOUD_ID == CATALOG["cloud"]["model"] + ":cloud", "Check the local relay tag")
    require(all(s.endswith(SAMPLE_VERSION) for s in RESULTS.values()) and
            all(OBSERVED[k]!=v for k,v in RESULTS.items()), "Check example versions")
    require(GO_KEY=="x-opencode-session", "Check the Go header name")
    require(routes["studio"]["model"]==LOCAL_ID,"Local model changed")
    require(terminal_receipt()=={"model":selection("studio"), "command":agent_call(), "message":"OK"},
            "Record a fresh CLI reply for the selected local model and exact command")
    # A newly recorded result may have the same model and a different
    # title. Catch stale raster assets even when their own hashes match.
    replies = read_json(ASSETS/"replies.json")
    require(art.info().get("prompts")==PROMPTS and art.info().get("replies")==replies,
            "Reshoot the native input and reply surfaces after an edit")
    for lang, line in (("zh","已连接"),("en","Connected")):
        reply = replies[lang]
        card = reply["card"]
        require(reply["prompt"]==PROMPTS[lang+"/hello"] and reply["model"]==LOCAL_ID,
                "Record a new local presentation after changing the prompt")
        require(line in card["text"] and not any(card[k] for k in ("image","files","options","table","wait_for_reply")),
                "Expected a text-only result")
        require(lang+"/reply" in frames, "Missing card in " + lang)
    require(set(PROMPTS)<=set(frames),"A native input state is missing")
    print("Native surfaces",len(frames),"and 181 cursor frames verified.",flush=True)


def delivery(cue, wav):
    """Keep reading aids out of public text and check each audible keystroke.

    VITS can collapse two H sounds into one. A correct transcript and file
    duration alone do not catch that. Require one timed, audible onset for
    every separately recorded letter in the three command demonstrations.
    The markers use the trimmed master, before any chapter pre-roll.
    """
    row,lang=cue.row,cue.lang
    name=row["id"]
    text=spoken(row,lang)
    require("|" not in row[lang] and "赛博憨豆" not in row[lang], "Reading aid in caption: "+name)
    if cue.zh:
        require(row[lang].count("CyberHand")+row[lang].count(".cyberhand")==text.count("赛博憨豆"),
                "Check Chinese brand pronunciation: "+name)
    expected={
        "npm-components":"chhchh" if cue.zh else "chchh",
        "check-start":"chh",
        "check-tray":"chh",
    }.get(name)
    if expected is None:
        require("|" not in text and "letters_"+lang not in row, "Unmarked spelling: "+name)
        return
    parts=[s.strip() for s in text.split("|")]
    letters="".join(s[0].lower() for s in parts if s in ("C.","H."))
    marks=row.get("letters_"+lang,[])
    require(all(parts) and letters==expected and len(marks)==len(expected),
            "Spelling and key marks disagree: "+name)
    require(all(b-a>=.21 for a,b in zip(marks,marks[1:])), "Letter timings overlap: "+name)
    for letter,sec in zip(expected,marks,strict=True):
        pos=round(sec*RATE)
        require(0<=pos<len(wav)-round(.145*RATE), "Letter outside take: "+name)
        # Use a relative energy floor so a replacement voice can be softer.
        # Check the consonant and the vowel together, never just one peak.
        onset=wav[pos:pos+round(.145*RATE)]
        require(np.std(onset)>.13*np.std(wav), f"Silent {letter} at {sec}s in {name}")
    # The complete command must remain readable while the spelled word
    # is being spoken. Inspect the caption at its actual key time in
    # each edition since the two introductions have different lengths.
    words=[(-3,"chh")]
    if name=="npm-components":
        words.insert(0,(0,"ch"))
    for n,command in words:
        # Still two separate attacks, but no deliberate half-second
        # spelling pauses. Check the actual key timings in both languages.
        onsets=marks[n:] if n<0 else marks[:len(command)]
        require(all(.21<=b-a<=.385 for a,b in zip(onsets,onsets[1:])),
                "Keep the spoken command brisk: "+name)
        start=cue.letters[n]
        last=cue.letters[n+len(command)-1]
        require(any(a<=start and last+.24<b and re.search(r"\b"+command+r"\b",text)
                    for a,b,text in cue.subs), "Subtitle cuts through "+command+": "+name)


def input_contacts(cue, provider, page):
    """Check the teaching pointer against the actual checkbox geometry.

    The sound pass observes every click the camera draws. Compare these
    contacts with the unmodified form, after the camera has settled. This
    catches a switch on the wrong row, a missing intermediate tap and a
    filename or content change that shifts a field away from the cursor.
    """
    name = cue.row["id"]
    clicks = [cue.duration * n for n in cue.row["clicks_"+cue.lang]]
    wanted = CATALOG[provider]["input"][1:]
    require(len(clicks)==len(wanted) and clicks and
            clicks[0]>.83 and clicks[-1]<cue.duration-.69 and
            all(b-a>.44 for a,b in zip(clicks,clicks[1:])),
            "Allow time to see each input click: "+name)
    hits = [tap for tap in timings(cue,expose) if tap[0]=="tap"]
    require(len(hits)==len(clicks), "Missing or extra input click: "+name)
    cam = Camera(page,key(cue,provider,"deployed"),CAPS)
    for item,at,mode in zip(hits,clicks,wanted,strict=True):
        _,when,_,px,py,_ = item
        x,y,w,h = cam.hit(f'Toggle("input", "{mode}")')
        u,v,r,s = cam.rect
        require(abs(when-at)<.0001 and x<px<x+w and y<py<y+h and
                u<x<x+w<u+r and v<y<y+h<v+s, "Wrong or cropped input: "+name+" / "+mode)


def sources(cues):
    lang = cues[0].lang
    state = manifest(lang)
    keys = set()
    last = 0.
    # Resolve all camera branches, including early menu states that would
    # disappear in an end-of-shot contact sheet. A null canvas issues no
    # drawing commands to a GPU and needs no display server.
    page = sk.MakeNullCanvas()
    seen_inputs = []
    for cue in cues:
        row = cue.row
        name = row["id"]
        keys.add(name)
        if row["shot"].startswith("inputs:"):
            provider = row["shot"].split(":")[1]
            seen_inputs.append(provider)
            input_contacts(cue,provider,page)
        item = state[name]
        require(item["signature"]==signature(row,lang), "Stale take: "+name)
        require(item["sha256"]==sha(AUDIO/lang/(name+".opus")), "Bad recording digest: "+name)
        wav = voice(row,lang)
        require(len(wav)==item["samples"] and np.isfinite(wav).all() and np.std(wav)>.002,
                "Check audio: "+name)
        require(cue.lead+len(wav)/RATE < cue.duration, "No margin after speech: "+name)
        delivery(cue,wav)
        for a,b,text in cue.subs:
            require(cue.start+a>=last-.0001 and .72<=b-a and b<cue.duration, "Caption timing: "+name)
            require(art.width(text,42 if cue.zh else 41,560)<1681., "Long caption: "+name)
            last = cue.start+b
        require(not cue.at((cue.frames-1)/cue.fps).caption,"Caption leaked across a cut: "+name)
        for t in (.015,.21,.39,.55,.72,.91,.99):
            draw(page,cue.at(cue.duration*t))
    require(len(seen_inputs)==len(CATALOG) and set(seen_inputs)==set(CATALOG),
            "Every provider needs its own input demonstration")
    require(set(state)==keys=={p.stem for p in (AUDIO/lang).glob("*.opus")},
            "Recording manifest and script have different lines")
    print(lang,len(keys),"recordings,",sum(len(c.subs) for c in cues),"subtitles verified.",flush=True)


def materials(folder,cues):
    lang=cues[0].lang
    packages=read_json(folder/"chapters.json")
    public=packages[lang]
    expected=index(cues)
    prefix=BASE+"-"+lang
    require(len(public["chapters"])==len(expected), "Missing chapters")
    alternate=packages["en" if lang=="zh" else "zh"]["chapters"]
    def alignment(ch):
        return ch["id"],len(ch["cues"]),{(kind,k):len(v) for kind in ("spelling","switches")
                                        for k,v in ch.get(kind,{}).items()}
    for shot,student,other,group in zip(expected,public["chapters"],alternate,groups(cues),strict=True):
        shot.update(docs(shot["id"],lang))
        shot.update(navigation(group))
        shot["cues"]=[[c.start,c.row[lang]] for c in group]
        require(student==shot, "Player data changed: "+shot["id"])
        lead=group[0].lead
        offset=student["entry"]-shot["start"]
        require(0.<=offset<=lead-.01+1e-6, "Player skips first phoneme: "+shot["id"])
        if shot["start"]>0. and lead>=.345:
            # This measures the decoded presentation frame. Checking
            # only the nominal seek time can miss a ghost of the prior UI.
            landed=int(offset*group[0].fps)/group[0].fps
            require(art.step(0.,.35,landed)>.975, "Previous title still visible: "+shot["id"])
        require(alignment(other)==alignment(student), "Incompatible player landmarks: "+shot["id"])
        for kind in ("spelling", "switches"):
            for pos,marks in student.get(kind,{}).items():
                cue=group[int(pos)]
                times=[0.,*marks,cue.duration]
                require(all(b>a for a,b in zip(times,times[1:])),
                        "Player landmarks overlap: "+cue.row["id"])
        require(all(url.startswith("https://") for _,url in student["links"]), "Untrusted handout link")
    # Check copyable JSON as the student receives it, including line
    # breaks and nested arrays. Verify scripts against the command strings
    # that the composited terminal wraps for readability.
    fields = {ch["id"]:ch["fields"] for ch in public["chapters"]}
    require(list(fields)[:9]==["skill","npm","auto","scripts","path","cargo","check","tray","connect"],
            "Keep the script routes adjacent and lead the self-install options with npm")
    require([v for _,v in fields["npm"]]==["node --version","npm --version",NPM,FALLBACK],
            "Check the npm walkthrough against the notes")
    require([value for _,value in fields["auto"]]==[AUTO_WIN,AUTO_UNIX], "Changed script command")
    require([value for _,value in fields["scripts"]]==[GET_WIN,WIN,GET_UNIX,UNIX],
            "Keep download and review before execution for each OS")
    cargo=[v for _,v in fields["cargo"]]
    require(cargo==["\n".join(CARGO_TOOLS),*("\n".join(CARGO_SETUP[k]) for k in ("win","mac","linux")),
                    CARGO_INSTALL,CARGO_ALIASES] and all(SAMPLE_VERSION not in v for v in cargo),
            "Use a supplied release version and create both short commands after compilation")
    for key in CATALOG:
        chapter = "local" if key=="studio" else key
        examples = [json.loads(v) for _,v in fields[chapter] if v.startswith("{")]
        require(examples==[models(key)], "Bad provider JSON for "+key)
    demo = [json.loads(v) for _,v in fields["files"] if v.startswith("{")]
    require(demo==[*files().values(), models(DEMO,VARIABLE)], "Configuration chapter mismatch")
    # A reader may jump directly from any platform to its complete
    # profile. Check the visible file bytes for each selection, including
    # defaults, the Go header and the absence of local credentials.
    options=public["profiles"]
    require(public["example"]==DEMO and set(options)=={
        "local" if k=="studio" else k for k in CATALOG if k!=DEMO}, "Incomplete file selector")
    for chapter,profile in options.items():
        key="studio" if chapter=="local" else chapter
        snippets={n:json.loads(v) for n,v in profile["fields"] if v.startswith("{")}
        require(snippets==files(key) and profile==docs("files",lang,profile=key),
                "Wrong configuration files for "+chapter)
    require(abs(public["duration"]-expected[-1]["end"])<.0001,"Player duration mismatch")
    for ext in (".srt",".vtt"):
        text=(folder/(prefix+ext)).read_text(encoding="utf-8")
        require(text.rstrip()==subtitles(cues,ext==".vtt").rstrip(),"Stale "+ext)
    script=(folder/(prefix+"-script.md")).read_text(encoding="utf-8")
    notes=(folder/(prefix+"-guide.md")).read_text(encoding="utf-8")
    require(SAMPLE_VERSION in notes and "Alt + X" in notes and "Option + X" in notes,
            "Match the example version and shortcuts to the film")
    for chapter in public["chapters"]:
        for _,value in chapter["fields"]:
            require(value in notes, "Missing copy field: "+value)
        for _,line in chapter["cues"]:
            require(line in script, "Missing transcript line: "+line)
    if lang=="zh":
        reading=(folder/(prefix+"-tts.md")).read_text(encoding="utf-8")
        for c in cues:
            block=f"### {c.row['id']}\n\n{spoken(c.row,lang).strip()}\n"
            require(block in reading,"Missing TTS copy: "+c.row["id"])
            for word, phones in terms(spoken(c.row, lang)).items():
                require(f"- `{word}`  ·  `{phones}`" in reading, "Missing technical reading: "+word)
        require(all("赛博憨豆" not in text for text in (script,notes,json.dumps(public,ensure_ascii=False))),
                "Phonetic spelling belongs only in the TTS script")
    with Image.open(folder/(prefix+".jpg")) as poster:
        require(poster.width>=1280 and poster.height*16==poster.width*9,"Wrong poster size")
        poster.verify()
    html=(folder/"index.html").read_text(encoding="utf-8")
    entry=(folder/"index-en.html").read_text(encoding="utf-8")
    require(entry==html.replace('<html lang="zh-Hans">','<html lang="en">',1),
            "English and Chinese launchers have different scripts")
    require("/* INLINE_SCRIPT */" not in html and "/* EDITIONS */" not in html and
            "/* FORMATS */" not in html,"Missing player code")
    require(json.dumps(packages,ensure_ascii=False,separators=(",",":")).replace("<","\\u003c") in html,
            "Embedded chapters are stale")
    # The companion notes and HD archive are staged independently of the
    # upload masters. No page may advertise an unavailable resolution.
    available = [h for h in (1080,2160) if all(
        (folder/f"{BASE}-{key}-{h}p.mp4").is_file() for key in LANG)]
    require("const formats = "+json.dumps(available)+"\n" in html,"Player lists the wrong videos")
    timings = (folder/(prefix+"-chapters.txt")).read_text(encoding="utf-8")
    description = folder/(prefix+"-description.txt")
    if description.is_file():
        copy = description.read_text(encoding="utf-8")
        require(all(field in copy for field in
                    (timings,GO_KEY,PROMPTS[lang+"/hello"],AUTO_WIN,AUTO_UNIX)),
                "Check public description and chapter times")
    credits=(folder/"CREDITS.txt").read_text(encoding="utf-8")
    require(all(term in credits for term in ("AI 合成","AI-generated","CC BY-NC-SA 4.0","KdaiP")),
            "Missing bilingual narration credits")
    # The student bundle contains only public fields. Do not export paths
    # from the workbench or paste anything resembling a live API credential.
    for path in [*folder.glob(prefix+"*.md"),folder/"index.html",folder/"chapters.json"]:
        text=path.read_text(encoding="utf-8")
        require(not re.search(r"(?i)\b(?:sk|tp|ghp|sk-ant)[-_][0-9a-z_-]{18,}|[A-Z]:[\\/](?:Users|AgentProjects|TTS)[\\/]",text),
                "Review private material in "+path.name)
    for word in ("本机验证","示范未登录","未登录示范","Mandarin","locally verified","unverified example",
                 "Wayland","X11",OBSERVED["ch --version"].split()[-1]):
        require(word.lower() not in html.lower(),"Review player copy: "+word)
    print(lang,"player, lecture notes and subtitle files verified.",flush=True)


def metadata(src,cues,width):
    video,=src.streams.video
    audio,=src.streams.audio
    length=sum(c.frames for c in cues)
    fps=cues[0].fps
    code="zho" if cues[0].zh else "eng"
    require(video.frames==length and video.average_rate==fps, "Wrong video rate or frame count")
    require((video.width,video.height)==(width,width*9//16), "Wrong video dimensions")
    require(video.codec_context.name=="h264" and video.format.name=="yuv420p","Expected AVC 4:2:0")
    require(video.codec_context.color_primaries==video.codec_context.color_trc==video.codec_context.colorspace==1,
            "BT.709 tags missing")
    require(audio.codec_context.name=="aac" and audio.rate==RATE and audio.layout.name=="stereo",
            "Wrong audio encoding")
    require("AI-generated" in src.metadata.get("comment",""),"Missing narration credit")
    for stream in (video,audio):
        require(stream.metadata.get("language")==code and
                abs(float(stream.duration*stream.time_base)-length/fps)<=.001,
                "Stream tag or duration mismatch")
    table=src.chapters()
    require(len(table)==len(index(cues)),"Chapter count changed")
    for a,b in zip(table,index(cues),strict=True):
        require(a["metadata"]["title"]==b["title"], "Chapter title mismatch")
        for edge in ("start","end"):
            require(abs(float(a[edge]*a["time_base"])-b[edge])<.0011, "Chapter time mismatch")
    return video,audio


def reference(cue,page):
    """Compare an encoded shot against its own vector sources.

    The CPU and GPU text rasters may differ by a fraction of a pixel.
    Average into small regions before comparing the actual frame to the
    cue. This still catches e.g. an old title, a late cut or a missing body.
    """
    surface,canvas=page
    draw(canvas,cue)
    rgb=surface.makeImageSnapshot().toarray(colorType=sk.ColorType.kRGBA_8888_ColorType)
    return Image.fromarray(rgb).convert("RGB").resize((480,270),Image.Resampling.LANCZOS)


def picture_check(path,cues,width,sheets):
    picks={c.first+int(c.frames*.74):c for c in cues}
    count=sum(c.frames for c in cues)
    page=art.paper(960)
    issue=[]
    scores=[]
    sheet=None
    n=0
    first=None
    with av.open(str(path)) as src:
        video,_=metadata(src,cues,width)
        video.codec_context.thread_count=6
        for j,frame in enumerate(src.decode(video)):
            require(frame.pts is not None and abs(float(frame.pts*frame.time_base)*cues[0].fps-j)<.01,
                    f"Video timing discontinuity at frame {j}")
            # The entire cut is a light composition. A missing texture,
            # blank render or black frame should not pass on duration alone.
            luma=frame.planes[0]
            strip=np.ndarray((frame.height,frame.width),np.uint8,buffer=luma,strides=(luma.line_size,1))
            small=strip[::max(1,width//110),::max(1,width//110)]
            require(small.mean()>90 and small.std()>1.1, f"Blank frame {j}")
            if j in picks:
                c=picks[j]
                now=c.at((j-c.first)/c.fps)
                shot=frame.to_image(dst_colorspace="ITU709",src_colorspace="ITU709").resize(
                     (480,270),Image.Resampling.LANCZOS)
                target=reference(now,page)
                diff=np.asarray(shot,dtype=np.float32)-np.asarray(target,dtype=np.float32)
                score=float(np.sqrt(np.mean(diff**2)))
                if score>13:
                    issue.append((c.row["id"],round(score,2)))
                scores.append(score)
                if sheets:
                    if n%12==0:
                        sheet=Image.new("RGB",(1440,4*295),"#f0f5fc")
                        first=n+1
                    x,y=n%3*480,(n%12)//3*295
                    sheet.paste(shot,(x,y))
                    ImageDraw.Draw(sheet).text((x+8,y+274),c.row["id"]+"  "+str(round(now.clock,2)),
                                               fill="#09234f")
                    if (n+1)%12==0 or n+1==len(picks):
                        sheet.save(sheets/f"{first:03d}.jpg",quality=95,subsampling=0)
                n+=1
                if n%24==0:
                    print(path.name,n,"of",len(cues),"shots",flush=True)
        require(j+1==count and n==len(cues),"Incomplete video decode")
    require(not issue,f"Inspect encoded shots {issue}")
    return {"frames":count,"compared":n,"max_rgb_rmse":round(max(scores),3)}


def audio_check(path,cues):
    # Decode sequentially into a single chapter buffer. Use the timestamps of
    # the AAC frames, not the container's rounded duration. AAC padding may
    # occupy part of the last packet and is excluded from the comparison.
    cue_sets=iter(groups(cues))
    step=RATE//cues[0].fps
    peak=0.
    lufs=[]
    matches=[]
    with av.open(str(path)) as src:
        stream=src.streams.audio[0]
        group=next(cue_sets)
        begin=pos=0
        size=sum(c.frames for c in group)*step
        block=np.empty((size,2),np.float32)
        for packet in src.decode(stream):
            require(abs(float(packet.pts*packet.time_base)*RATE-pos)<.1, "Audio discontinuity")
            data=packet.to_ndarray().T
            require(np.isfinite(data).all(),"Broken audio samples")
            offset=0
            while group and offset<len(data):
                idx=pos+offset-begin
                take=min(size-idx,len(data)-offset)
                block[idx:idx+take]=data[offset:offset+take]
                offset+=take
                if idx+take!=size:
                    break
                # Four times oversampling catches peaks between the 48 kHz
                # sample points, including overshoot after AAC encoding.
                for p in range(0,size, RATE*4):
                    pcm=block[max(0,p-40):p+RATE*4+40]
                    peak=max(peak,float(np.max(np.abs(resample_poly(pcm,4,1,axis=0)))))
                lufs.append(float(METER.integrated_loudness(block)))
                for c in group:
                    start=c.first*step-begin+round(c.lead*RATE)
                    expected=vocal(voice(c.row,c.lang))
                    real=block[start:start+len(expected)].mean(axis=1)
                    correlation=np.dot(real,expected)/math.sqrt(np.dot(real,real)*np.dot(expected,expected))
                    require(correlation>.94, "Wrong recording or speech offset on " + c.row["id"])
                    matches.append(float(correlation))
                begin+=size
                group=next(cue_sets,None)
                if group:
                    size=sum(c.frames for c in group)*step
                    block=np.empty((size,2),np.float32)
            pos+=len(data)
    require(not group and 0<=pos-begin<=1024 and len(matches)==len(cues),"Missing audio")
    require(min(lufs)>-22 and max(lufs)<-12 and 0<peak<1,"Review chapter loudness or clipping")
    return {"samples":begin,"chapter_lufs":[round(min(lufs),2),round(max(lufs),2)],
            "dbtp":round(20*math.log10(peak),2),"min_voice_match":round(min(matches),5)}


def check_movie(folder,cues,height,sheets=False):
    name=f"{BASE}-{cues[0].lang}-{height}p"
    path=folder/(name+".mp4")
    CHECKS.mkdir(exist_ok=True,parents=True)
    graphics=CHECKS/name if sheets else None
    if graphics:
        graphics.mkdir(exist_ok=True)
    data=picture_check(path,cues,height*16//9,graphics)
    data.update(audio_check(path,cues))
    data.update(bytes=path.stat().st_size,sha256=sha(path),name=path.name)
    (CHECKS/(name+".json")).write_text(json.dumps(data,indent=2)+"\n",encoding="utf-8")
    print(json.dumps(data),flush=True)
    return data


def main():
    parser=ArgumentParser(description=__doc__)
    parser.add_argument("--lang",choices=LANG,nargs="+",default=list(LANG))
    parser.add_argument("--folder",type=Path,default=RELEASE)
    parser.add_argument("--materials",action="store_true",help="Check the offline package")
    parser.add_argument("--movies",type=int,nargs="+",choices=(1080,2160))
    parser.add_argument("--sheets",action="store_true",help="Save a contact sheet for each twelve shots")
    parser.add_argument("--fps",type=int,default=30,choices=(24,25,30,48,50,60))
    args=parser.parse_args()
    native()
    for lang in args.lang:
        cues=cut(lang,args.fps)
        sources(cues)
        if args.materials or args.movies:
            materials(args.folder,cues)
        for height in args.movies or ():
            check_movie(args.folder,cues,height,args.sheets)


if __name__=="__main__":
    main()
