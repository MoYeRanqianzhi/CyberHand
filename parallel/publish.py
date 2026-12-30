"""Assemble two local All Hands release kits after independent projection.

A tight allow-list separates publisher files, inspection material and example
scripts. Nothing here uploads a file, calls a vendor, signs in to a service,
creates a real release or edits a tag. The candidate stays in the cache
until the movie, the original negatives, both viewers and both work kits
agree. install_print.py then verifies the copy at the user-facing path.
"""
from argparse import ArgumentParser
from hashlib import file_digest
import json
import re
from zipfile import ZipFile, ZIP_STORED

from PIL import Image

from timeline import (CACHE,EDITOR_REV,EDITOR,FPS,FRAMES,REEL,PRODUCT,URL,TITLE,read,
                      master_frame)
from deliver_hands import NAMES,OUT,path,verify_source
from details import CUTS,PROOF
from companion import STORY
from inspect_crops import edge_report
from screen_print import digest,certified
from print_density import validated
from recheck_product import confirmed
from workshop import WORK,SHOP,rust,BRIEF
from schedule import proof
from bank import folder,take_provenance
from chart_excerpt import confirmed_clip

PUBLISH=OUT/"Publish"
# The player has all thirteen cues at frame precision. Group them into
# larger chapters for public descriptions in whole seconds, without
# revealing what the last shot will become before the camera gets there.
CHAPTERS=[
    ("open","画一对锦鲤","Painting two koi"),
    ("cut","把画剪进宣传片","Editing the very film you’re watching"),
    ("show","用一句话调整发布会时间","Rescheduling a launch by voice"),
    ("guide","把 Excel 图表放进 PPT，再送上大屏","Taking an Excel chart to PowerPoint and the stage"),
    ("buy","用 cyberhand run 查 96 个商品页","Checking 96 listings with cyberhand run"),
    ("two","CLI、Harness 与模型","CLI, Harness and models"),
    ("build","用 CyberHand 开发 CyberHand","Building CyberHand with CyberHand"),
    ("wall","最后一幕","One last shot")
]
TEXT={
"zh":"""CyberHand 0.1.0 ｜ 一起动手

画两条锦鲤，再把它们剪进这支片子。

“发布会改到晚上八点。”邀请函、报名页和幻灯片一起改好，开场提醒也顺延到 19:30。Excel 里的报名曲线进了 PPT，随后出现在舞台大屏上。

新店要 40 盏蓝灯，最晚周三到货。算上运费，96 个商品页里哪一款最划算？

CyberHand 让 AI 直接操作电脑，也能读写代码、运行测试。我们还用它开发 CyberHand 自己。

{chapters}

项目仓库
{url}

样例目录中的 96 页比价和 Rust 回归测试均已实际运行。商品与报名数据为虚构。画面经过剪辑和动画编排，光标和屏幕数量用于表现分工。无实际下单或对外发版。""",
"en":"""CyberHand 0.1.0 | All Hands

Paint two koi and cut them into this film.

“Move the launch to 8 PM.” The invitation, signup page and opening slide all change. The reminder moves to 7:30 PM. A chart of the day’s signups goes from Excel to PowerPoint to the big screen.

A new shop needs 40 blue lamps by Wednesday. Which of 96 listings has the best price once you add shipping?

CyberHand lets AI work in your apps, edit code and run tests. We also use it to build CyberHand itself.

{chapters}

Project
{url}

We ran the comparison across 96 local demo listings and executed the Rust regression test. The catalogue and signup data are fictional. The film compresses time and uses cursor and screen choreography to show collaboration. No order was placed or release published."""
}
NOTES="""CyberHand   /   一起动手   /   All Hands

打开 index.html 离线播放。切换语言或清晰度，按 13 个章节跳看，也可以打开说明字幕。
每条时长 2 分 6 秒 40 帧，60 fps。原生 4K 和 1080p 两种尺寸。原创器乐与拟音，无旁白。
发布用文件在 Publish 下，中文和英文各一包。可编辑简介中保留了示例数据和演绎范围。
在 Proof/index.html 把 4K 视频原寸裁片与无损画面对照。1:1 按设备像素显示。
Proof/Launch 下按语言分放 15 秒制图片段、4416 × 2484 图表原图、Excel 和 PPT。片段画面与 1080p 正片逐帧相同，音乐首尾有短淡入淡出。可编辑图表采用原生渐变面积图。PPT 第二页为静帧，完整开场片由样例包中的网页版播放。
Proof/Koi 下是可以回放和拆分图层的画室。工作样例包在 Proof 下，完整解压后阅读 README.md。
历史素材归档在 Studies，未收入发布包。

Open index.html offline. Switch language or size, jump between 13 chapters and turn on optional captions.
Each cut runs 2 minutes, 6 seconds and 40 frames at 60 fps in UHD or HD. Original instrumental score and sound design. No narration.
Publish contains a separate distribution ZIP for each language and editable descriptions.
Open Proof/index.html to compare the actual decoded UHD crops with the lossless frames at 1:1.
Proof/Launch contains the 15-second chart sequence, 4416 × 2484 original artwork, workbook and slide deck by language. The excerpt retains the HD pictures and fades the edges of the soundtrack. Editable versions use native area charts. Slide two holds a still. Play the full opening clip in the browser deck in the work kit.
Proof/Koi holds the interactive drawing. Extract the work kit under Proof and open README.md to try the examples.
Studies contains archival material, excluded from the distribution kits.
"""


def description(lang):
    entries=[]
    for key,z,e in CHAPTERS:
        sec=REEL[key]//FPS
        entries.append(f"{sec//60:02}:{sec%60:02}  "+(z if lang=="zh" else e))
    return TEXT[lang].format(chapters="\n".join(entries),url="https://"+URL)+"\n"


def credits(lang):
    if lang=="zh":
        return """一起动手   /   CyberHand 0.1.0

本包为中文版。选择一条 MP4 发布，另有 4K PNG、1080p JPEG 封面和 SRT、WebVTT 说明字幕。
时长 2 分 6 秒 40 帧。影片为 60 fps，SDR BT.709，H.264 视频与 48 kHz 立体声 AAC。可按需附加字幕。
0.1.0 为片中系列标识。GitHub 页面为发版演示。Skydive 登录预览需具备相应服务权限。
输入框、语音条与光标由产品绘制。语音条使用离线提示语驱动，旁排文字由影片添加，音轨没有人声。
绘画、剪辑、同步改期、演示稿制作、协作与代码键入经过动画编排。
原创配乐和拟音为本片制作，使用程序合成与本地 CC0 单音素材。单音来源为 Versilian Studios。
"""
    return """All Hands   /   CyberHand 0.1.0

English edition. Choose one MP4 to publish. Included are a 4K PNG and HD JPEG cover plus optional SRT and WebVTT captions.
2 minutes, 6 seconds and 40 frames at 60 fps. SDR BT.709, H.264 video with 48 kHz stereo AAC.
0.1.0 identifies the product series. The GitHub release screen is a demonstration. Skydive sign-in preview requires service access.
CyberHand rendered the editor, voice meter and cursors. An offline guide drove the bars. The film adds the words alongside them. No voice is audible.
Drawing, editing, rescheduling, slide production, teamwork and code entry are animated sequences.
Original score and sound design created for this film with synthesis and local CC0 instrument samples from Versilian Studios.
"""


def copy_file(lang):
    return PUBLISH/("CyberHand-"+lang+"-description.txt")


def notes_file(lang):
    return PUBLISH/("CyberHand-"+lang+"-notes.txt")


def drafts():
    PUBLISH.mkdir(parents=True,exist_ok=True)
    assert PRODUCT=="0.1.0" and FRAMES==7600
    times=[REEL[k]//FPS for k,_,_ in CHAPTERS]+[FRAMES//FPS]
    assert times[0]==0 and min(b-a for a,b in zip(times,times[1:]))>=10
    for lang in TEXT:
        for file,body in [(copy_file(lang),description(lang)),(notes_file(lang),credits(lang))]:
            assert "alpha" not in body and PRODUCT in body and TITLE[lang] in body
            if lang=="en":assert not re.search(r"[\u3400-\u9fff]",body)
            file.write_text(body,encoding="utf-8")
        print(copy_file(lang),flush=True)


def payload(lang):
    stem="CyberHand-"+lang
    return [path(lang,w) for w in NAMES]+[
        OUT/"Artwork"/(stem+"-cover."+ext) for ext in ("png","jpg")]+[
        OUT/"Captions"/(stem+"."+ext) for ext in ("srt","vtt")]+[copy_file(lang),notes_file(lang)]


def samples(lang):
    return [PROOF/f"All-Hands-{lang}.zip",PROOF/"Koi"/f"Twin-koi-{lang}.html"]


def extracts(lang):
    """Expose the featured artwork and its editable counterparts directly.

    Take bytes from the already verified ZIP. Do not use a working copy,
    include a build receipt or put these files into the publication kit.
    """
    root=PROOF/"Launch"/lang
    root.mkdir(parents=True,exist_ok=True)
    kit,_=samples(lang)
    witness=read(WORK/(kit.stem+".json"))
    assert witness["sha256"]==digest(kit)
    exported=[]
    with ZipFile(kit) as bundle:
        for name in ["03.png","signups.xlsx","launch.pptx","signups.csv","schedule.json"]:
            content=bundle.read("launch/"+name)
            file=root/("signups.png" if name=="03.png" else name)
            file.write_bytes(content)
            assert file.read_bytes()==content
            if name=="03.png":
                assert digest(file)==witness["slides"]["artwork_sha256"]
                with Image.open(file) as chart:
                    assert chart.size==(4416,2484)
                    chart.verify()
            exported.append(file)
    return exported


def evidence(lang):
    """Record what was photographed versus choreographed without exposing
    host paths or browser state. Separate screen counts from distinct jobs.
    """
    reg=read(CACHE/"registered.json")
    matches={}
    for part,(start,_) in EDITOR.items():
        a=reg[lang+"-"+part]
        assert [p["frame"] for p in a["frames"]]==list(range(start+27,start+85))
        assert a["rect"]==[360,802,3480,1442] and a["peak"]==0
        matches[part]=dict(frames=len(a["frames"]),peak=a["peak"],rect=a["rect"])
    # Voice has a shorter window and a different crop than the four
    # authored text inputs. Count only complete, stationary composites.
    voice=read(CACHE/"voice-registered.json")[lang]
    n=REEL["voice"]
    assert voice["samples"]==REEL["sync"]-n==225 and voice["bars"]==32
    assert voice["moving"]>120 and voice["rect"]==[120,802,2200,1442]
    assert [v["frame"] for v in voice["frames"]]==list(range(n+40,n+164))
    assert max(v["peak"] for v in voice["frames"])==voice["peak"]==0
    matches["voice"]={k:v for k,v in voice.items() if k!="frames"}
    matches["voice"]["frames"]=len(voice["frames"])
    kit,replay=samples(lang)
    check=read(WORK/(kit.stem+".json"))
    assert check["sha256"]==digest(kit) and check["command"]=="cyberhand run --file lamps.js"
    assert check["shop"]==read(SHOP/lang/"lamps.json")["result"]
    assert check["slides"]["sequence"]==[1,2,3,4,1]
    example=check["slides"]["office"]
    assert example["schedule"]==proof(lang)
    assert example["points"]==12 and example["editable_chart_slide"]==3
    assert example["cumulative"]==BRIEF["signups"]
    assert example["hourly"][-1]==410 and sum(example["hourly"])==2480
    pencil=read(CACHE/"drawing"/(CACHE/"drawing/selected.txt").read_text().strip()/"results.json")
    assert pencil[lang]["sha256"]==digest(replay)
    suite=read(CACHE/"suite"/lang/"suite.json")
    assert not suite["layout"] and suite["language"]==lang
    for num,h in suite["media"].items():assert digest(master_frame(lang,int(num)))==h
    for name,h in suite["files"].items():assert digest(CACHE/"suite"/lang/(name+".png"))==h
    for name,h in suite["stems"].items():assert digest(CACHE/"sound"/(name+".wav"))==h
    bank=folder(lang,False)
    wall=read(CACHE/"wall"/("audit-"+lang+".json"))
    assert wall["lang"]==lang and wall["panels"]==13411 and wall["centre"]==REEL["wall"]-1
    assert read(bank/"bank.json")["takes"]==take_provenance(lang)
    for name,h in wall["sha256"].items():assert digest(bank/name)==h
    return dict(native_before_encoding=matches,work_kit=check,painting=pencil[lang],
                chart_excerpt=confirmed_clip(lang)[1],
                suite=dict(negative_count=len(suite["media"]),stems=suite["stems"]),wall=wall)


def source_record():
    return dict(film=TITLE,series=PRODUCT,fps=FPS,frames=FRAMES,
                native_source=EDITOR_REV,shop_cli=read(SHOP/"source.json")["cli"],
                test=rust()["rust/test.txt"].decode().splitlines(),
                later_verification=confirmed(),
                choreography=read(CACHE/"assembly.json"),
                scope=["Offscreen rendering of the product input and cursor.",
                       "Offline guide driving the native voice meter. Editorial type beside the meter.",
                       "No microphone, speech service, spoken track or live calendar changes.",
                       "Live local catalogue comparison. Fictional shop and event.",
                       "Procedural painting and animated editing, launch and GitHub sequences.",
                       "Reenacted typing of real Rust code. Actual filtered release test.",
                       "Cursor and screen counts illustrate collaboration. Timings are edited."],
                versions={lang:evidence(lang) for lang in TEXT})

def pictures(lang):
    stem="CyberHand-"+lang
    root=PROOF/lang
    return [PROOF/(stem+"-details.png"),PROOF/(stem+"-overview.jpg"),root/"frames.json"]+[
        root/f"{n:04}-{key}{tail}.png" for key,(n,*_) in CUTS.items() for tail in ("","-source")]


def verify_player():
    root=CACHE/"screening"
    folder=root/(root/"release.txt").read_text(encoding="ascii")
    report=read(folder/"report.json")
    assert report["status"]=="ok" and len(report["result"])==4
    visits=list(reversed(range(len(STORY["chapters"]))))
    views=[]
    for view in report["result"]:
        states=view["states"]
        assert states["visited"]==visits and len(states["results"])==6
        views.append((view["width"],view["height"]))
    # Don't certify yesterday's test if any viewer or media file changed.
    stamp=(folder/"report.json").stat().st_mtime_ns
    media=[path(l,w) for l in TEXT for w in NAMES]
    assert all(file.stat().st_mtime_ns<=stamp for file in [OUT/"index.html",*media,*samples("zh"),*samples("en")])
    # The one-to-one comparison lives beside the films. Require the
    # in-browser pixel test and the independent screenshot match after
    # the actual PNGs were generated. The test strip has its own receipts.
    loupe=root/(root/"loupe.txt").read_text(encoding="ascii")
    control=read(loupe/"report.json")
    patches=read(loupe/"display.json")
    at=(loupe/"report.json").stat().st_mtime_ns
    assert control["status"]=="ok" and [p["width"] for p in patches]==[1440,820,390,320]
    assert all(p["max"]==0 for p in patches)
    assert len(control["result"])==4 and all(row["count"]==len(CUTS)*4 for row in control["result"])
    assert all(file.stat().st_mtime_ns<=at for file in [PROOF/"index.html",*pictures("zh"),*pictures("en")])
    return dict(viewports=views,chapters=len(visits),caption_cues=len(STORY["descriptions"]),
                comparison=dict(crops_per_language=len(CUTS),display_patches=patches))


def certify(lang):
    verify_source(lang)
    result=[]
    for width in NAMES:
        record=certified(path(lang,width))
        result.append({k:record[k] for k in ("file","size","sha256","bit_rate","width")})
        result[-1]["luma_detail"]=validated(record)
        for group,fields in {
            "audio":("samples","lufs","lra","dbtp","corr","pcm_sha256"),
            "video":("frames","keyframes","mean_range"),
            "comparison":("ssim_y","minimum","minimum_frame","psnr_y","readings")
        }.items():
            result[-1][group]={k:record[group][k] for k in fields}
    assert len({item["audio"]["pcm_sha256"] for item in result})==1
    manifest=read(PROOF/lang/"frames.json")
    assert manifest["sha256"]==result[0]["sha256"] and len(manifest["crops"])==len(CUTS)
    # These are paired 4K crops. The smaller release has a different
    # pixel grid and its own independent full-length comparison above.
    assert result[0]["width"]==3840
    result[0]["edge_comparison"]=edge_report(lang,manifest)
    for name,size in [("png",(3840,2160)),("jpg",(1920,1080))]:
        with Image.open(OUT/"Artwork"/f"CyberHand-{lang}-cover.{name}") as im:
            assert im.size==size
            im.verify()
    for file in payload(lang)+pictures(lang):
        assert file.is_file() and file.stat().st_size>0
        if file.suffix in (".srt",".vtt"):
            assert file.read_text(encoding="utf-8").count(" --> ")==len(STORY["descriptions"])
    return result


def checksums(files,relative_to=None):
    key=lambda f:f.name if relative_to is None else f.relative_to(relative_to).as_posix()
    return "".join(digest(f)+"  "+key(f)+"\n" for f in sorted(files,key=key))


def pack(lang):
    files=payload(lang)
    target=PUBLISH/f"CyberHand-{PRODUCT}-{lang}.zip"
    work=target.with_suffix(".in-progress")
    manifest=checksums(files)
    with ZipFile(work,"w",compression=ZIP_STORED,allowZip64=True) as bundle:
        for file in files:bundle.write(file,file.name)
        bundle.writestr("SHA256SUMS.txt",manifest)
    with ZipFile(work,"r") as bundle:
        assert set(bundle.namelist())=={"SHA256SUMS.txt",*[file.name for file in files]}
        assert len(bundle.infolist())==len(files)+1
        assert all("-"+lang+"-" in file.name or "-"+lang+"." in file.name for file in files)
        assert bundle.read("SHA256SUMS.txt").decode()==manifest
        for line in manifest.splitlines():
            expected,name=line.split("  ")
            with bundle.open(name) as member:
                assert file_digest(member,"sha256").hexdigest()==expected
    print(target.name,round(work.stat().st_size/2**20,2),"MiB verified",flush=True)
    work.replace(target)
    return target


def finish():
    result=dict(player=verify_player(),films={l:certify(l) for l in TEXT})
    assert len({result["films"][l][0]["audio"]["pcm_sha256"] for l in TEXT})==2
    report=PROOF/"inspection.json"
    report.write_text(json.dumps(result,indent=2),encoding="utf-8")
    sources=PROOF/"takes.json"
    sources.write_text(json.dumps(source_record(),ensure_ascii=False,indent=2)+"\n",encoding="utf-8")
    (OUT/"README.txt").write_text(NOTES,encoding="utf-8")
    files=[report,sources,PROOF/"index.html",OUT/"index.html",OUT/"README.txt",OUT/"Artwork"/"pointer.png"]
    for lang in TEXT:
        files.extend([*payload(lang),*pictures(lang),*samples(lang),*extracts(lang),
                      confirmed_clip(lang)[0],pack(lang)])
    assert len(set(files))==len(files)
    # Emit a closed inventory. Historical previews, editor cache and
    # partially written packages cannot accidentally become deliverables.
    found={f for f in OUT.rglob("*") if f.is_file() and f!=OUT/"SHA256SUMS.txt"}
    if found!=set(files):raise ValueError(("Inventory mismatch",found^set(files)))
    sums=checksums(files,relative_to=OUT)
    (OUT/"SHA256SUMS.txt").write_text(sums,encoding="ascii",newline="\n")
    print(len(files),"publication and inspection files",flush=True)


if __name__=="__main__":
    p=ArgumentParser(description=__doc__)
    p.add_argument("--drafts",action="store_true")
    opts=p.parse_args()
    drafts()
    if not opts.drafts:finish()
