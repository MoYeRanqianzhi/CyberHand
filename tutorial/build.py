"""Build the two public movies, notes, subtitles and an offline HD edition.

A normal build only reads material under tutorial/. Re-recordings, product
builds and provider documentation checks are independent editorial steps.
"""
from argparse import ArgumentParser
from pathlib import Path
from shutil import copyfile
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile
import os

from course import BUILD, LANG, RELEASE
from export import BASE, publish
from film import render
from timeline import cut
from verify import materials, metadata, native, sha, sources

import av


def name(language, height):
    return f"{BASE}-{language}-{height}p.mp4"


def checksums(paths):
    """Use the common sha256sum format for a classroom copying the folder."""
    return "".join(sha(p)+"  "+p.name+"\n" for p in sorted(paths))


def entries(folder, resolutions):
    # Never sweep the editor's release folder into a public archive.
    # It may also contain a previous rough cut and the artist's previews.
    common = ["index.html","index-en.html","chapters.json","cursor.png","CREDITS.txt"]
    paths = [folder/filename for filename in common]
    for lang in LANG:
        suffixes = [".jpg",".srt",".vtt","-guide.md","-script.md","-chapters.txt","-timing.json"]
        if lang=="zh":
            suffixes.append("-tts.md")
        paths.extend(folder/(BASE+"-"+lang+s) for s in suffixes)
        paths.extend(folder/name(lang,h) for h in resolutions)
    return paths


def archive(folder, cuts, *, handout=False):
    """Ship the HD set or the companion guide for streaming viewers.

    Generate the HTML inside an isolated directory so it references only
    the files that travel with it. Neither package contains UHD masters
    or the text intended for the publisher's video description.
    """
    BUILD.mkdir(parents=True,exist_ok=True)
    folder.mkdir(parents=True,exist_ok=True)
    target=folder/(BASE+("-guides.zip" if handout else "-offline.zip"))
    temp=target.with_suffix(".partial.zip")
    with TemporaryDirectory(dir=BUILD) as room:
        room=Path(room)
        for language in (() if handout else LANG):
            src=folder/name(language,1080)
            if not src.is_file():
                raise FileNotFoundError(src)
            try:
                os.link(src,room/src.name)
            except OSError:
                # Cross-volume or non-NTFS filesystems can lack hard links.
                copyfile(src,room/src.name)
        publish(room)
        for cues in cuts.values():
            materials(room,cues)
        paths=entries(room,[] if handout else [1080])
        with ZipFile(temp,"w",allowZip64=True) as z:
            for item in paths:
                codec=ZIP_STORED if item.suffix in (".mp4",".jpg",".png") else ZIP_DEFLATED
                z.write(item,arcname=item.name,compress_type=codec)
            z.writestr("SHA256SUMS",checksums(paths))
        with ZipFile(temp) as z:
            names={p.name for p in paths}|{"SHA256SUMS"}
            if set(z.namelist())!=names or len(z.namelist())!=len(names):
                raise ValueError("Unexpected item in the portable package")
            broken=z.testzip()
            if broken:
                raise ValueError("Bad archive member: "+broken)
    temp.replace(target)
    print(target.name,target.stat().st_size,"bytes",flush=True)
    return target


def finish(folder,cuts,package=True):
    resolutions=[h for h in (1080,2160) if all((folder/name(lang,h)).is_file() for lang in LANG)]
    if 1080 not in resolutions:
        raise ValueError("Package both 1080p editions together")
    for height in resolutions:
        for lang,lines in cuts.items():
            with av.open(str(folder/name(lang,height))) as container:
                metadata(container,lines,height*16//9)
    publish(folder)
    for cues in cuts.values():
        materials(folder,cues)
    files=entries(folder,resolutions)
    files.extend(folder/f"{BASE}-{lang}-description.txt" for lang in LANG)
    if package:
        files.append(archive(folder,cuts))
        files.append(archive(folder,cuts,handout=True))
    (folder/"SHA256SUMS").write_text(checksums(files),encoding="utf-8",newline="\n")
    print("Open",folder/"index.html","or",folder/"index-en.html",flush=True)


def main():
    parser=ArgumentParser(description=__doc__)
    parser.add_argument("--folder",type=Path,default=RELEASE)
    parser.add_argument("--gpu",action="store_true",help="Use Skia GL and NVIDIA AVC encoding")
    parser.add_argument("--with-4k",action="store_true",help="Also render the two UHD movies")
    parser.add_argument("--no-zip",action="store_true",help="Skip the student downloads")
    parser.add_argument("--package-only",action="store_true",help="Use existing movies with matching cuts")
    parser.add_argument("--guides-only",action="store_true",help="Only package notes, transcripts and subtitles")
    args=parser.parse_args()
    if args.guides_only and (args.no_zip or args.package_only or args.with_4k or args.gpu):
        parser.error("--guides-only needs no video or packaging options")
    native()
    cuts={lang:cut(lang,30) for lang in LANG}
    for cues in cuts.values():
        sources(cues)
    if args.guides_only:
        archive(args.folder,cuts,handout=True)
        return
    if not args.package_only:
        for h in ([1080,2160] if args.with_4k else [1080]):
            for lang,cues in cuts.items():
                dest=args.folder/name(lang,h)
                render(cues,dest,h*16//9,encoder="h264_nvenc" if args.gpu else "libx264",gpu=args.gpu)
    finish(args.folder,cuts,package=not args.no_zip)


if __name__=="__main__":
    main()
