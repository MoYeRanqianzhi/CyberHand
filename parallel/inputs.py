"""Record four requests per language and the color-coded studio crew.

Use the same unmodified GPU line layout, tray activation, shape rendering
and cursor paint as the application, compiled in an isolated Git archive.
Calling activate in this fixture only changes the local editor state.
No endpoint receives the prompts and the local names never leave the test.
"""
import argparse
import json

from timeline import NATIVE, EDITOR, REEL
import native_take as rig

# label key, display text and project colors. The first ten are shared
# with the workbench assets, the others name the tasks on the mixing desk.
ROLES = [
    ("reel","素材","Media",0x245eee), ("fx","音效","Foley",0x9b430c),
    ("score","配乐","Score",0x007c62), ("curve","曲线","Curve",0x7040bb),
    ("sound","电平","Gain",0xbc3163), ("head","回放","Play",0x067593),
    ("trim","裁切","Trim",0xb35705), ("dissolve","叠化","Blend",0x5452b8),
    ("sync","同步","Sync",0x398229), ("tail","片尾","Outro",0xbd3345),
    ("mask","蒙版","Mask",0x0a7d80), ("tone","色温","Temp",0xc54215),
    ("speed","变速","Speed",0x9143c1), ("grain","纹理","Grain",0x784171),
    ("fade","淡入","Fade",0x1f7094), ("level","对比","Contrast",0x425d90),
    ("intro","片头","Intro",0x165dd5), ("cut","分割","Split",0xb73859),
    ("ink","墨线","Ink",0x184094), ("leaf","水草","Reeds",0x007865),
    ("scale","鳞片","Scales",0x986300), ("red","朱砂","Red",0xbf340d),
    ("blue","石青","Blue",0x056fb4), ("foam","水纹","Water",0x027c8c),
    ("stock","库存","Stock",0x9d4095), ("ship","交期","Delivery",0x187654),
    ("price","报价","Quote",0x185fd1), ("notes","讲稿","Notes",0x7041bf),
]
# Each pipe separates a composition commit, not a separate task. Keep
# English space advances in the time of the previous word. The reader can
# start on the first group while the rest of the line is arriving.
PROMPTS = {
    "paint":("画|两条|锦鲤，|剪进|这支|宣传片。","Draw |two |koi. |Cut |them |into |this |film."),
    "show":("把|资料|做成|发布会|演示稿|和|开场片。","Make |the |launch |deck |and |opening |video."),
    "buy":("比价。|40 盏|蓝色|台灯，|最晚|周三|到货。","Compare |prices. |40 |blue |lamps |by |Wednesday."),
    "build":("检查|光标|尖端，|补个|回归|测试。","Add |a |regression |test |for |the |cursor |tip.")
}
SUBMIT = 129


def cues():
    for lang in ("zh","en"):
        for name,(_,length) in EDITOR.items():
            zh = lang=="zh"
            groups = PROMPTS[name][0 if zh else 1].split("|")
            frames = [{} for _ in range(length)]
            if name=="show":
                frames[6]["attach"] = "发布会.zip" if zh else "Launch.zip"
                frames[11]["ultrahand"] = True
            if name=="build":
                frames[12]["persistent"] = True
            for i,g in enumerate(groups):
                for j,ch in enumerate([g] if zh else g):
                    k = round(8 + (i+j/len(g))*66/(len(groups)-.4))
                    frames[k]["type"] = frames[k].get("type","")+ch
            frames[SUBMIT]["activate"] = "Send"
            yield dict(name=lang+"-"+name, frames=frames, cards=int(name=="show"))


def configure():
    rig.OUT = NATIVE
    rig.cues = cues
    rig.ROLES = rig.ROLES[:10]+ROLES


if __name__=="__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--verify",action="store_true")
    options = parser.parse_args()
    configure()
    if options.verify:
        rig.check()
    else:
        rig.shoot(False,False)
    log = json.loads((NATIVE/"actions.json").read_text(encoding="utf-8"))
    assert len(log)==8
    for take in log:
        print(take["shot"],take["actions"],take["max_caret"],take["light_frames"])
