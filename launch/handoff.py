"""Package one clean set per publication language.

The older concept lives elsewhere in the same local release directory.
Never glob that directory or include unreviewed files. The compressed
media need only ZIP storage. Read each member back through the ZIP reader
and check both its CRC and its original SHA-256 before replacing a bundle.
"""
from argparse import ArgumentParser
from hashlib import file_digest
import json
from zipfile import ZipFile, ZIP_STORED

from PIL import Image

from compare import edge_report
from continuity import CACHE, FPS, OUT, PRODUCT, URL, read
from deliver import NAMES, path
from detail import CUTS, PROOF
from evidence import record as source_record
from inspect_print import digest, certified
from package import STORY

PUBLISH=OUT/"Publish"
TEXT={
    "zh":"""CyberHand 0.1.0｜周五，准时开场

周五的发布会从晚上七点改到八点。邀请函改了，演示稿改了，开场片也剪好了。还有哪一处写着七点？

先让 CyberHand 把报名数据做成图表，放进演示稿，再剪好开场片。上线前，用 cyberhand run 在四种屏幕尺寸下检查三个网页。片中还有一段开发故事，看看我们怎样用 CyberHand 测试它自己的光标。

{chapters}

{url}

网页检查和光标测试均在本地实际运行。发布会、编辑操作、代理复核和 GitHub 草稿为剧情演示。""",
    "en":"""CyberHand 0.1.0 | Showtime on Friday

Friday’s launch moves from 7 PM to 8 PM. The invite, slides and opening film are ready. Where does it still say 7 PM?

Watch CyberHand chart sign-up data, add the chart to the slides and cut the opening film. Before we go live, we use cyberhand run to check three pages at four screen sizes. Then step inside the code to see how we use CyberHand to test its own pointer.

{chapters}

{url}

We ran the browser checks and the Rust test locally. The launch, editing gestures, agent review and GitHub release draft are staged.""",
}

# Group the shorter story beats into chapter links suitable for a short
# video description. Keep the reveal unspoiled in the optional copy.
ID_LIST=(0,2,4,5,6,7,8,9,11)
NOTES="""CyberHand   /   周五，准时开场   /   Showtime on Friday

打开 index.html 离线看片。点章节跳转，可切换语言、4K 或 1080p，按需打开说明字幕。
每版 2 分 45 秒，60 帧每秒。中文和英文各自有本地化画面及按键声，原创器乐和音效，无旁白。
国内外分发素材分放在 Publish 下的两个 ZIP 中。每个包带两种清晰度、封面、字幕和一份可修改的简介。
Proof/index.html 可拖动分界线对照压缩前与 4K 成片的同一区域。1:1 按设备像素显示，还能查看四格原图。
Proof 另收录从最终 4K 影片解码的原寸裁片、缩略分镜和检测记录。
文件名中含 Concept 的早期试片及 Studies 目录仅供历史参考，请勿发布。

Open index.html to watch offline. Switch language or resolution, jump to chapters and turn on optional captions.
Each film runs 2:45 at 60 fps. The on-screen text and keystrokes are localized. Original score and sound effects, no voice-over.
Publish contains one ZIP per language with both resolutions, artwork, captions and an editable description.
Open Proof/index.html to compare the original images to the decoded 4K movies at 1:1. Drag the divider to compare.
Proof also contains the individual PNGs, contact sheets and inspection results.
Older Concept files and the Studies directory are excluded from the publication packages.
"""


def description(lang):
    entries=[]
    for index in ID_LIST:
        n,z,e=STORY["chapters"][index]
        caption=z if lang=="zh" else e
        if index==0:caption="发布会改期与素材准备" if lang=="zh" else "A new time for the launch"
        sec=n//FPS
        entries.append(f"{sec//60:02}:{sec%60:02}  {caption}")
    return TEXT[lang].format(chapters="\n".join(entries),url="https://"+URL)+"\n"


def copy_file(lang):
    return PUBLISH/("CyberHand-"+lang+"-description.txt")


def drafts():
    PUBLISH.mkdir(parents=True,exist_ok=True)
    for lang in TEXT:
        copy_file(lang).write_text(description(lang),encoding="utf-8")
        print(copy_file(lang),flush=True)


def payload(lang):
    stem="CyberHand-"+lang
    return [path(lang,w) for w in NAMES]+[
        OUT/"Artwork"/(stem+"-cover."+ext) for ext in ("png","jpg")]+[
        OUT/"Captions"/(stem+"."+ext) for ext in ("srt","vtt")]+[copy_file(lang)]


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
    assert all(file.stat().st_mtime_ns<=stamp for file in [OUT/"index.html",*media])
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
    result=[]
    for width in NAMES:
        record=certified(path(lang,width))
        result.append({k:record[k] for k in ("file","size","sha256","bit_rate","width")})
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
        assert len(bundle.infolist())==len(files)+1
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
        files.extend([*payload(lang),*pictures(lang),pack(lang)])
    assert len(set(files))==len(files)
    sums=checksums(files,relative_to=OUT)
    (OUT/"SHA256SUMS.txt").write_text(sums,encoding="ascii",newline="\n")
    print(len(files),"publication and inspection files",flush=True)


if __name__=="__main__":
    p=ArgumentParser(description=__doc__)
    p.add_argument("--drafts",action="store_true")
    opts=p.parse_args()
    drafts()
    if not opts.drafts:finish()
