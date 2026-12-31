"""Publish local-only learning materials, timed from the final recorded voices.

The viewer uses embedded chapter data, not fetch(), so the folder can be
opened from disk or copied to a classroom with no web server. No third-party
player, analytics, model key or operating-system font is required to render.
"""
from argparse import ArgumentParser
from html import escape
from pathlib import Path
import json

from PIL import Image
import skia as sk

from course import ASSETS, CATALOG, LANG, LEXICON, RELEASE, ROOT, spoken, terms
from examples import DEMO
from film import groups, index
from art import paper, pens
from guidebook import AUTO_UNIX, AUTO_WIN, GO_KEY, PROJECT, REQUEST
from notes import PROMPTS, docs
from stage import hero
from timeline import cut

BASE = "CyberHand-01"
TITLE = {"zh":"安装与配置", "en":"Installation and setup"}


def stamp(s, vtt=False):
    whole, ms = divmod(round(s*1000),1000)
    hours, rem = divmod(whole,3600)
    m, sec = divmod(rem,60)
    return f"{hours:02d}:{m:02d}:{sec:02d}"+("." if vtt else ",")+f"{ms:03d}"


def clock(s):
    # Navigation chapter text points to the start of the dissolve. The
    # exact fractional time remains available in the MP4 and in the player.
    m, t = divmod(int(s),60)
    return f"{m:02d}:{t:02d}"


def navigation(group):
    """Seek before the first phoneme and pair the same keys across edits.

    Keep the public [time, text] transcript rows unchanged. Optional
    spelling landmarks are relative to their row. A proportion of the
    whole sentence would land on a different h in the two recordings.
    The isolated hint in Chinese ("one more h") is not a typed letter.
    """
    first=group[0]
    # At 30 fps an offset of 305 ms still shows the old title when a
    # chapter link lands paused. Use the final frame
    # before speech with 10 ms left, far enough inside that frame to avoid
    # rounding back to its predecessor when the browser seeks in seconds.
    # A longer lead need not delay the cut past its 350 ms transition.
    frame=int(max(0.,min(.35,first.lead-.011))*first.fps)
    offset=min(max(0.,first.lead-.01),frame/first.fps+.001)
    entry=first.start+(offset if first.start else 0.)
    data={"entry":entry}
    for i,cue in enumerate(group):
        if cue.row["shot"].startswith("inputs:"):
            # Each input is a separate action. The order is shared, but
            # the spoken words are at different offsets in each language.
            data.setdefault("switches",{})[str(i)]=[
                t * cue.duration for t in cue.row["clicks_"+cue.lang]]
        if "letters_"+cue.lang not in cue.row:
            continue
        times=cue.letters
        # Bound the final h of each word on both sides. Otherwise a
        # following explanation of different length could swallow its tail.
        keys=list(times[-3:])
        if cue.row["id"]=="npm-components":
            keys=[*times[:2],times[1]+.29,*keys]
        keys.append(keys[-1]+.29)
        data.setdefault("spelling",{})[str(i)]=keys
    return data


def save(folder,name,value):
    target=folder/name
    target.write_text(value.rstrip()+"\n",encoding="utf-8",newline="\n")
    return target


def description(lang, chapters):
    """Give the publisher a ready-to-paste text with this edit's timing.

    Refer to the same prompt and header as the player. Re-timing a single
    line in one language also shifts its chapter markers automatically.
    """
    project = "https://" + PROJECT
    if lang == "zh":
        intro = [
            "CyberHand 第一课｜从安装到收到第一条回复", "",
            "把安装 Skill 发给已有的 AI 助手，让它帮你安装。自己动手可用 npm、官方脚本或 Cargo。脚本可以直接运行，也可以先下载检查。",
            "用鼠标从托盘打开配置页，跳到自己的模型平台。喜欢改文件的同学可以直接看进阶章节。",
            "按服务商支持的类型勾选图片、音频和视频，保存并设为主模型，然后发一条消息。", "",
            "项目首页  " + project, "",
            "复制这句话发给已有的助手", REQUEST, "",
            "一键安装会立即运行官方脚本。先核对仓库地址，只选对应系统的一条。", "",
            "Windows PowerShell", AUTO_WIN, "", "macOS 或 Linux", AUTO_UNIX, "",
            "在 CyberHand 浮窗里发送", PROMPTS["zh/hello"], "",
            "使用 OpenCode Go 时，在「会话请求头」填 " + GO_KEY + "。只填名称。", "",
            "章节",
        ]
        credit = "曼波配音由 AI 合成并剪辑，使用 KdaiP 的 BertVITS2pp。配音按 CC BY-NC-SA 4.0 共享。"
    else:
        intro = [
            "CyberHand 01 | Install CyberHand and get your first reply", "",
            "Send the install skill to your AI assistant, or install CyberHand yourself with npm, the official scripts or Cargo. Run a script directly or review it first.",
            "Use the tray menu to set up your provider, or skip to the chapter on editing configuration files.",
            "Choose the media inputs your provider supports, save the model and select it. Then send a message from the floating window.", "",
            "Project page  " + project + "/blob/main/README.en.md", "",
            "Send this to your current assistant", REQUEST, "",
            "These commands run the official installer immediately. Check the repository address and use just one.", "",
            "Windows PowerShell", AUTO_WIN, "", "macOS or Linux", AUTO_UNIX, "",
            "Send this from CyberHand", PROMPTS["en/hello"], "",
            "For OpenCode Go, enter " + GO_KEY + " in Session header. Enter the name alone.", "",
            "Chapters",
        ]
        credit = "Edited AI-generated Manbo narration made with KdaiP’s BertVITS2pp. Narration shared under CC BY-NC-SA 4.0."
    return "\n".join([*intro,*chapters,"",credit,
                     "https://huggingface.co/KdaiP/BertVITS2pp_finetuned",
                     "https://creativecommons.org/licenses/by-nc-sa/4.0/"])


def subtitles(cues,vtt):
    rows=["WEBVTT\n"] if vtt else []
    num=1
    last=0.
    for c in cues:
        for a,b,text in c.subs:
            assert c.start+a >= last-1e-4 and b>a
            last=c.start+b
            if not vtt:
                rows.append(str(num))
            rows.extend([stamp(c.start+a,vtt)+" --> "+stamp(last,vtt),
                         escape(text,quote=False) if vtt else text,""])
            num+=1
    return "\n".join(rows)+"\n"


def write_notes(folder,cues,edition):
    lang=cues[0].lang
    z=lang=="zh"
    suffix=BASE+"-"+lang
    title="CyberHand 01  ·  "+TITLE[lang]
    label=LANG[lang]
    credit=("曼波 · AI 合成配音" if z else "Manbo · AI-generated narration")
    talk=[f"# {title}", "", credit, ""]
    tts=["# CyberHand 01  ·  TTS 读音稿","",
         "CyberHand 读作「赛博憨豆」。竖线分隔单独录制的片段，竖线本身不发音。",
         "「这一航」和「命令航」中的「航」提示读 háng。字幕、讲义和屏幕使用正式拼写。",
         "文末附中文短语拼音和英文术语音素。录音时只朗读逐句正文。", ""]
    aid=[f"# {title}","",credit,"",
         ("安装方式选一种，模型配置选一家。配置后跳到「发送第一条消息」。" if z else
          "Pick one installation method and one provider. Finish at Send your first message."),""]
    table=index(cues)
    lines=[]
    flat=[]
    for item,group in zip(table,groups(cues),strict=True):
        at=clock(item["start"])
        name=item["title"]
        row=docs(item["id"],lang)
        lines.append(at+"  "+name)
        item.update(row)
        item.update(navigation(group))
        item["cues"]=[]
        heading=f"## {at}  {name}"
        aid.extend([heading,"",row["intro"],""])
        for caption,value in row["fields"]:
            syntax="json" if value.startswith("{") else "text"
            aid.extend(["**"+caption+"**","","```"+syntax,value,"```",""])
        aid.extend(["- "+v for v in row["tips"]])
        aid.extend(["","  ·  ".join(f"[{v}]({url})" for v,url in row["links"]), ""])
        talk.extend([heading,""])
        tts.extend([heading,""])
        for c in group:
            item["cues"].append([c.start,c.row[lang]])
            flat.append({"id":c.row["id"],"at":round(c.start,4),
                         "seconds":round(c.duration,4),"copy":c.row[lang]})
            talk.extend([c.row[lang],""])
            # A tail space in a take can tune phrasing. Do not let the
            # Markdown reader turn those spaces into stray line breaks.
            tts.extend([f"### {c.row['id']}","",spoken(c.row,"zh").strip(),""])
    aid.extend(["---","",("配音使用 KdaiP 的 BertVITS2pp 曼波权重。制作时合成并剪辑，公开发布请保留 AI 合成说明。"
                         if z else "AI speech made with KdaiP’s BertVITS2pp Manbo weights. Keep the AI disclosure when publishing."),
                "", "[BertVITS2pp](https://github.com/KdaiP/BertVITS2pp) · "
                "[Manbo](https://huggingface.co/KdaiP/BertVITS2pp_finetuned) · "
                "[CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/)"])
    save(folder,suffix+".srt",subtitles(cues,False))
    save(folder,suffix+".vtt",subtitles(cues,True))
    save(folder,suffix+"-script.md","\n".join(talk))
    save(folder,suffix+"-guide.md","\n".join(aid))
    save(folder,suffix+"-chapters.txt","\n".join(lines))
    save(folder,suffix+"-description.txt",description(lang,lines))
    save(folder,suffix+"-timing.json",json.dumps(flat,indent=2,ensure_ascii=False))
    if z:
        tts.extend(["## 中文短语拼音",""])
        for line in LEXICON.read_text(encoding="utf-8").splitlines():
            val=json.loads(line)
            tts.append(f"- {val['word']}  ·  {val['pinyin']}")
        # Export only the labels in this cut. A cropped review copy must
        # be usable without guessing which readings go with its dialogue.
        phones = {}
        for cue in cues:
            phones.update(terms(spoken(cue.row, "zh")))
        tts.extend(["", "## 英文术语音素", "",
                    "BertVITS2pp 按完整词组和大小写匹配。音素间用空格分隔，逗号表示停顿。", ""])
        for word in sorted(phones, key=lambda k: (k.casefold(), k)):
            tts.append(f"- `{word}`  ·  `{phones[word]}`")
        save(folder,suffix+"-tts.md","\n".join(tts))
    # Make a poster without touching the editor, any window or a display.
    surface,canvas=paper(1600)
    hero(canvas,cues[0].at(3.15))
    pixel=surface.makeImageSnapshot().toarray(colorType=sk.ColorType.kRGBA_8888_ColorType)
    Image.fromarray(pixel).convert("RGB").save(folder/(suffix+".jpg"),quality=94,subsampling=0)
    # A selector in the file chapter keeps the provider name in all
    # documents consistent, including slash-qualified gateway model IDs.
    # The static handout retains the profile demonstrated in the film.
    profiles={("local" if key=="studio" else key): docs("files",lang,profile=key)
              for key in CATALOG if key!=DEMO}
    edition[lang]=dict(name=label,title=title,duration=table[-1]["end"],chapters=table,
                       profiles=profiles,example=DEMO)
    print(lang,len(cues),"takes,",len(table),"chapters,",clock(table[-1]["end"]),flush=True)


def publish(folder=RELEASE,fps=30,raw=False):
    folder.mkdir(parents=True,exist_ok=True)
    data={}
    for lang in LANG:
        write_notes(folder,cut(lang,fps,raw=raw),data)
    template=(ROOT/"player.html").read_text(encoding="utf-8")
    script=(ROOT/"player.js").read_text(encoding="utf-8")
    assert template.count("/* INLINE_SCRIPT */")==1 and "</script" not in script.lower()
    template=template.replace("/* INLINE_SCRIPT */",script)
    for name in ["EDITIONS","FORMATS"]:
        assert template.count("/* "+name+" */null")==1
    embedded=json.dumps(data,ensure_ascii=False,separators=(",",":")).replace("<","\\u003c")
    # Rebuilds may ship only HD. Never display a dead quality toggle
    # or link to a print that is not actually in this folder.
    formats=[p for p in (1080,2160) if all(
        (folder/f"{BASE}-{lg}-{p}p.mp4").exists() for lg in LANG)]
    page=template.replace("/* EDITIONS */null",embedded).replace("/* FORMATS */null",json.dumps(formats))
    save(folder,"index.html",page)
    save(folder,"index-en.html",page.replace('<html lang="zh-Hans">','<html lang="en">',1))
    save(folder,"chapters.json",json.dumps(data,ensure_ascii=False,indent=2))
    raw_icon=pens()[66].toarray(colorType=sk.ColorType.kRGBA_8888_ColorType)
    Image.fromarray(raw_icon).save(folder/"cursor.png")
    # The viewer-facing notice travels without the working tree. Its
    # references must work even when opened from the handout alone.
    save(folder,"CREDITS.txt",(ASSETS/"narration/CREDITS.txt").read_text(encoding="utf-8"))
    return data


if __name__=="__main__":
    parser=ArgumentParser(description=__doc__)
    parser.add_argument("--folder",type=Path,default=RELEASE)
    parser.add_argument("--fps",type=int,choices=(24,25,30,48,50,60),default=30)
    parser.add_argument("--raw",action="store_true")
    args=parser.parse_args()
    publish(args.folder,args.fps,args.raw)
