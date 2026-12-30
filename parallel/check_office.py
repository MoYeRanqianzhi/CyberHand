"""Check the actual workbook, slides and editable chart in a handout.

Build-time validation covers recalculation, rendering and package structure.
Here catch stale files in a bilingual ZIP and mismatched chart caches, using
the independent sample CSV. No user document or Office session is needed.
"""
from io import BytesIO
from zipfile import ZipFile
import xml.etree.ElementTree as ET

from timeline import choose,read
from schedule import proof
from office import selected


def get_cells(archive,page):
    """Resolve shared strings and reject malformed or invalid cached cells."""
    symbols=["".join(x.itertext()) for x in ET.fromstring(archive.read("xl/sharedStrings.xml"))]
    xml=ET.fromstring(archive.read(f"xl/worksheets/sheet{page}.xml"))
    order=("sheetViews sheetFormatPr cols sheetData conditionalFormatting "
           "dataValidations hyperlinks printOptions pageMargins pageSetup drawing").split()
    indexes=[order.index(n.tag.split("}")[-1]) for n in xml]
    assert indexes==sorted(set(indexes))
    assert all(len(view.findall("{*}pane"))<=1 for view in xml.findall(".//{*}sheetView"))
    values={}
    formulas={}
    for cell in xml.findall(".//{*}c"):
        key=cell.get("r")
        kind=cell.get("t","n")
        assert kind!="e"
        raw=cell.findtext("{*}v")
        if raw is None:continue
        values[key]=symbols[int(raw)] if kind=="s" else float(raw) if kind=="n" else raw
        if cell.find("{*}f") is not None:formulas[key]=cell.findtext("{*}f")
    return values,formulas


def chart(archive):
    """The native chart has one area series, with a gradient in saved XML."""
    item,=[f for f in archive.namelist() if f.endswith("/chart1.xml")]
    graph=ET.fromstring(archive.read(item))
    curve,=graph.findall(".//{*}areaChart/{*}ser")
    ramp=curve.findall("{*}spPr/{*}gradFill/{*}gsLst/{*}gs")
    assert len(ramp)>=4
    assert ramp[0].find("{*}srgbClr").get("val")=="3ADAC0"
    assert ramp[-1].find("{*}srgbClr").get("val")=="9826E7"
    return curve,[e.text for e in curve.findall(".//{*}f")]


def verify(room,lang,rows):
    """Tie CSV, Excel formulas, PowerPoint series and their worksheet together."""
    source=selected()/lang
    times=[r[0] for r in rows]
    increments=[int(r[1]) for r in rows]
    counts=[int(r[2]) for r in rows]
    assert len(times)==12 and counts[-1]==2480 and increments[-1]==410
    assert [sum(increments[:i]) for i in range(1,13)]==counts
    assert read(room/"schedule.json")==proof(lang)
    assert all((room/n).read_bytes()==(source/n).read_bytes() for n in ["launch.pptx","signups.xlsx"])
    with ZipFile(room/"signups.xlsx") as x:
        values,formulas=get_cells(x,1)
        title=choose(lang,"报名表","Signups")
        _,refs=chart(x)
        assert refs==[f"'{title}'!"+col for col in ["$A$2:$A$13","$C$2:$C$13"]]
        for n,(time,new,count) in enumerate(zip(times,increments,counts,strict=True),2):
            assert time==f"{round(values[f'A{n}']*24):02}:00"
            assert values[f"B{n}"]==new and values[f"C{n}"]==count
            assert f"B{n}" in formulas[f"C{n}"]
        night,rules=get_cells(x,2)
        assert night["B2"]==proof(lang)["request"]
        before,after=[[round(night[f"{c}{i}"]*1440) for i in range(6,10)] for c in "CD"]
        assert before==[1080,1110,1140,1145] and after==[1080,1170,1200,1205]
        assert rules["D6"]=="C6" and all("D8" in rules[f"D{i}"] for i in [7,9])
    with ZipFile(room/"launch.pptx") as p:
        slides=ET.fromstring(p.read("ppt/presentation.xml"))
        assert len(slides.findall(".//{*}sldId"))==4
        for i in range(1,5):
            notes=ET.fromstring(p.read(f"ppt/notesSlides/notesSlide{i}.xml"))
            pars=notes.findall(".//{*}p")
            text=[v.findtext(".//{*}t") for v in pars]
            assert text[0]=="Notes" and text[2:5]==[None,None,"Sources"] and text[1] and text[5]
            assert all(pars[j].find(".//{*}rPr").get("b")=="1" for j in (0,4))
            assert all(pars[j].find(".//{*}buChar") is not None for j in (1,5))
            if i==3:assert title+"!A1:C13" in text[5]
        cover=ET.fromstring(p.read("ppt/slides/slide1.xml"))
        assert proof(lang)["after"]["start"] in "".join(cover.itertext())
        page=ET.fromstring(p.read("ppt/slides/slide3.xml"))
        assert len(page.findall(".//{*}chart"))==1
        assert {"2,480","+410"}.issubset({v.text for v in page.findall(".//{*}t")})
        curve,refs=chart(p)
        assert refs==["'Chart Data'!"+v for v in ["$B$1","$A$2:$A$13","$B$2:$B$13"]]
        assert [v.text for v in curve.findall("{*}cat//{*}v")]==times
        assert [int(v.text) for v in curve.findall("{*}val//{*}v")]==counts
        excel,=[f for f in p.namelist() if f.endswith(".xlsx")]
        with ZipFile(BytesIO(p.read(excel))) as x:
            cells,_=get_cells(x,1)
            assert [cells[f"A{n}"] for n in range(2,14)]==times
            assert [cells[f"B{n}"] for n in range(2,14)]==counts
            assert title+"!A1:C13" in cells["A15"]
    return dict(points=len(times),hourly=increments,cumulative=counts,
                editable_chart_slide=3,schedule=proof(lang))
