/**
 * Build the editable examples for All Hands using the same event fixture as
 * the camera. The movie and HTML show the full optical treatment. Office uses
 * native chart series instead, so editing points never leaves a baked curve.
 */
import fs from "node:fs/promises";
import JSZip from "jszip";
import path from "node:path";
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { FileBlob, Presentation, PresentationFile, SpreadsheetFile, Workbook } from "@oai/artifact-tool";

const workspaceDir = process.cwd();
const run = path.basename(workspaceDir);
const inputs = JSON.parse(await fs.readFile("input.json", "utf8"));
const { SKILL_DIR, RUNTIME_PYTHON } = process.env;
const tool = file => path.join(SKILL_DIR, "container_tools", file);
const { finalizePresentation, makeSpeakerNotesParagraphs, applyPresentationChartFont } =
  await import(pathToFileURL(tool("artifact_tool_utils.mjs")).href);
const totals = inputs.signups;
const hours = totals.map((_, i) => String(i + 6).padStart(2, "0") + ":00");
const newPeople = totals.map((v, i) => v - (totals[i - 1] ?? 0));
const number = n => n.toLocaleString("en-US");
const ink = "#0B204B", quiet = "#435576", blue = "#164BED", violet = "#6429CA";
const light = "#F2F6FE", aqua = "#E2F8F7", edit = "#FFF3D5", rule = "#C7D8F1";
const none = {style:"solid", width:0, fill:"none"};
const prism = "linear(0deg, #00A9AC 0%, #038DDC 31%, #2157FC 57%, #7E2ED3 100%)";
// A translucent edge-to-edge fill survives dismissal of the chart editor.
// Its stops run diagonally, from the low counts at dawn to the last hour.
const volume = "linear(318deg, #3ADAC0/65 0%, #4CC8D7/73 16%, #20ACEB/78 31%, #2C90FA/62 44%, #226DF8/80 58%, #5352FA/68 72%, #6D3AED/81 88%, #9826E7/92 100%)";
const paper = "linear(320deg, #E8FBFF 0%, #FBFDFF 52%, #F2EEFF 100%)";
const savePNG = async (file, blob) => fs.writeFile(file, new Uint8Array(await blob.arrayBuffer()));
assert.equal(totals.length, 12);
assert.equal(totals.at(-1), 2480);
assert.equal(newPeople.at(-1), 410);

function settings(lang) {
  const L = (zh, en) => lang === "zh" ? zh : en;
  const font = L("Microsoft YaHei", "Segoe UI");
  const draft = path.join(workspaceDir, lang);
  const output = path.join(workspaceDir, "outputs", run, lang);
  return { L, lang, font, draft, output, schedule: inputs.schedule[lang],
           table: L("报名表", "Signups"), times: L("发布会日程", "Schedule"),
           metric: L("累计报名人数", "Total signups") };
}

function styleSheet(sheet, bounds, family) {
  sheet.showGridLines = false;
  const r = name => sheet.getRange(name);
  const font = (color=ink, bold=false, size=10) => ({name:family, size, bold, color});
  r(bounds).format = { font:font(), verticalAlignment:"center", rowHeight:23 };
  const heading = cells => {
    r(cells).format = { fill:aqua, font:font("#075B5E",true),
                         horizontalAlignment:"center", verticalAlignment:"center" };
  };
  return { r, heading, font };
}

// Match the A1:C13 selection visible in the macro photograph. Column B is
// the hourly input and C is the live running count. A missing entry breaks
// the count until it is restored. A genuine zero leaves the count unchanged.
function signups(book, cfg) {
  const { L, font:family, table, metric } = cfg;
  const sheet = book.worksheets.getItem(table);
  const { r, heading, font } = styleSheet(sheet,"A1:O16",family);
  r("A1:A16").format.columnWidth = 15;
  r("B1:C16").format.columnWidth = 15;
  r("D1:D16").format.columnWidth = 3;
  r("E1:O16").format.columnWidth = 7.5;
  r("A1:C1").values = [L(["时间","新增报名","累计报名"],["Time","New","Total"])];
  r("A2:B13").values = newPeople.map((amount,i)=>[(i+6)/24,amount]);
  r("C2:C13").formulas = newPeople.map((_,i)=>{
    const k=i+2;
    const valid='AND(COUNT(B'+k+')=1,B'+k+'>=0,B'+k+'=INT(B'+k+'))';
    // A nonnumeric predecessor must not be silently counted as zero.
    return [k===2 ? '=IF('+valid+',B2,"")' :
      '=IF(AND(COUNT(C'+(k-1)+')=1,'+valid+'),C'+(k-1)+'+B'+k+',"")'];
  });
  heading("A1:C1");
  r("A2:A13").setNumberFormat("hh:mm");
  r("B2:C13").setNumberFormat("#,##0");
  r("A2:C13").format.horizontalAlignment="right";
  r("B2:B13").format.fill=edit;
  r("C2:C13").format.font=font(blue,true);
  r("C13").format.fill="#F1EAFF";
  r("C13").format.font=font(violet,true);
  r("A13:C13").format.borders={top:{style:"thin",color:rule}};
  sheet.dataValidations.add({range:"B2:B13",rule:{type:"whole",operator:"greaterThanOrEqual",formula1:0}});
  r("B2:B13").conditionalFormats.addCustom('=OR(COUNT(B2)=0,B2<0,B2<>INT(B2))',
    {fill:"#FFE6E6",font:{color:"#941124",bold:true}});
  r("A15").values=[[L("发布会示例数据取自 signups.csv。","Sample launch data from signups.csv.")]];
  r("A15").format.font={...font(quiet),italic:true};
  r("E15").values=[[L("修改 B 列的每小时新增人数，累计人数和图表会随之更新。","Edit the hourly counts in column B to update the totals and chart.")]];
  r("E15").format.font=font(quiet);

  const chart = sheet.charts.add("area", [r("A1:A13"),r("C1:C13")]);
  chart.setPosition("E1","O13");
  chart.hasLegend=false;
  chart.title=metric;
  chart.apply({ titleTextStyle:{typeface:family,fontSize:13.333333,bold:true,fill:ink},
                areaOptions:{grouping:"standard"},chartFill:paper,chartLine:none,
                plotAreaFill:"none",plotAreaLine:none });
  const axis={typeface:family,fontSize:12,fill:quiet};
  chart.xAxis={axisType:"textAxis",numberFormatCode:"hh:mm",numberFormatSourceLinked:false,
               majorGridlines:null,minorGridlines:null,textStyle:axis};
  chart.yAxis={min:0,position:"right",numberFormatCode:"#,##0",numberFormatSourceLinked:false,
               textStyle:axis,majorGridlines:{style:"solid",fill:"#E5EBF5",width:1},minorGridlines:null};
  const series=chart.series.items[0];
  series.line={style:"solid",fill:prism,width:1.5};
  series.fill=volume;
  chart.displayBlanksAs="gap";
  assert.equal(chart.series.items.length,1);
  assert.match(series.formula,/\$?C\$?2:\$?C\$?13$/);
  assert.match(series.categoryFormula,/\$?A\$?2:\$?A\$?13$/);
}

// Make the distinction in the revised scene testable. The venue time is
// absolute. Reminder and demo follow the start in both columns. Derive the
// fixed offsets once instead of copying four hard-coded totals.
function scheduleSheet(book,cfg) {
  const { L, font:family, times, schedule:s }=cfg;
  const sheet=book.worksheets.getItem(times);
  const { r, heading, font }=styleSheet(sheet,"A1:F14",family);
  r("A1:A14").format.columnWidth=2;
  r("B1:B14").format.columnWidth=26;
  r("C1:D14").format.columnWidth=22;
  r("E1:E14").format.columnWidth=3;
  r("F1:F14").format.columnWidth=39;
  r("B2").values=[[s.request]];
  r("B2").format.font=font(ink,true,14);
  r("B2:F2").format.borders={bottom:{style:"thin",color:rule}};
  r("B3").values=[[times]];
  r("B3").format.font=font(quiet);
  r("A5").values=[["x"]];
  r("A5").format.font=font(rule);
  r("B5:D5").values=[L(["项目","原时间","新时间"],["Event","Original time","New time"])];
  heading("B5:D5");
  r("B6:B9").values=L(["入场","开场提醒","发布会开场","现场演示"],
                        ["Doors open","Reminder","Launch","Live demo"]).map(x=>[x]);
  r("F6").values=[[L("场馆按原时间开放。","The venue keeps its opening time.")]];
  r("F8").values=[[L("调整开场时间后，提醒和演示同步更新。","The reminder and demo follow the start.")]];
  // Express offsets next to the scenes they control. Reuse them below as
  // integer minute inputs so the units remain obvious to a spreadsheet user.
  r("B11:B12").values=L(["提前提醒（分钟）","演示间隔（分钟）"],
                         ["Reminder lead (min)","Demo delay (min)"]).map(x=>[x]);
  r("C11:C12").values=[[s.minutesBefore],[s.minutesAfter]];
  r("C6").values=[[18/24]];
  r("D6").formulas=[["=C6"]];
  r("C8:D8").values=[[19/24,20/24]];
  for (const col of ["C","D"]) {
    for (const [row,operand,driver] of [[7,"-",11],[9,"+",12]]) {
      const cell=col+"8", offset="$C$"+driver;
      r(col+row).formulas=[['=IF(AND(COUNT('+cell+','+offset+')=2,'+offset+'>=0),MOD('+cell+operand+offset+'/1440,1),"")']];
    }
  }
  r("C6:D9").setNumberFormat(L("hh:mm","h:mm AM/PM"));
  r("C6:D12").format.horizontalAlignment="right";
  r("C6:C9").format.font=font(quiet);
  r("D6:D9").format.font=font(blue,true);
  r("D8").format.fill=edit;
  r("B8").format.font=font(ink,true);
  r("F6:F9").format.font=font(quiet);
  r("F7").values=[[L("提前量见 C11。","C11 sets the reminder lead time.")]];
  r("F9").values=[[L("间隔见 C12。","C12 sets the delay before the demo.")]];
  r("B14").values=[[L("这是本地练习。修改表格不会发出通知。","This local example sends no notifications.")]];
  r("B14").format.font={...font(quiet),italic:true};
}

// The exporter creates a two-column sheet for each chart but leaves the
// category heading, formatting and source blank. Package a complete, newly
// authored workbook in the same slot before finalizing the presentation.
// Keep the native formula references and point cache intact. Do not touch
// either workbook after export, or any external file on the presenter's PC.
async function bindData(rawPath,candidatePath,cfg,source) {
  const archive=await JSZip.loadAsync(await fs.readFile(rawPath));
  const xlsx=archive.file(/\/embeddings\/[^/]+[.]xlsx$/);
  const parts=archive.file(/\/charts\/chart\d+[.]xml$/);
  assert.equal(xlsx.length,1);
  assert.equal(parts.length,1);
  const xml=await parts[0].async("string");
  for(const binding of ["$B$1","$A$2:$A$13","$B$2:$B$13"]) {
    assert.ok(xml.includes("'Chart Data'!"+binding));
  }
  const book=Workbook.create({defaultFont:cfg.font});
  const data=book.worksheets.add("Chart Data");
  const {r,heading,font}=styleSheet(data,"A1:B15",cfg.font);
  r("A1:B1").values=[[cfg.L("时间","Time"),cfg.metric]];
  r("A2:B13").values=hours.map((hour,i)=>[hour,totals[i]]);
  r("B2:B13").setNumberFormat("#,##0");
  r("A1:B15").format.columnWidth=26;
  r("A2:B13").format.horizontalAlignment="right";
  heading("A1:B1");
  r("A15").values=[["Source: "+source]];
  r("A15").format.font={...font(quiet),italic:true};
  book.recalculate();
  const file=path.join(cfg.draft,"chart-data.xlsx");
  await (await SpreadsheetFile.exportXlsx(book)).save(file);
  const check=await SpreadsheetFile.importXlsx(await FileBlob.load(file));
  const values=check.worksheets.getItem("Chart Data");
  assert.deepEqual(values.getRange("B2:B13").values.flat(),totals);
  assert.deepEqual(values.getRange("A2:A13").values.flat(),hours);
  assert.ok(values.getRange("A15").values[0][0].endsWith(source));
  await savePNG(path.join(cfg.draft,"edit.png"),
      await check.render({sheetName:"Chart Data",range:"A1:G16",scale:1,format:"png"}));
  archive.file(xlsx[0].name,await fs.readFile(file));
  await fs.writeFile(candidatePath,await archive.generateAsync({type:"nodebuffer",compression:"DEFLATE"}));
  return parts[0].name;
}

// The optical frames are original camera negatives for the launch job.
// Set type separately so the venue and signup numbers remain editable.
async function deck(cfg) {
  const {L,font,output,draft,metric,table,times,schedule}=cfg;
  const fontPolicy={basis:"design",families:[font]};
  const ppt=Presentation.create({slideSize:{width:1280,height:720}});
  const slide=()=>{
    const s=ppt.slides.add();
    s.background.fill=paper;
    return s;
  };
  const image=async (s,i,alt)=>{
    const data=await fs.readFile(inputs.exposures[i]);
    s.images.add({blob:data.buffer.slice(data.byteOffset,data.byteOffset+data.byteLength),
      alt,contentType:"image/png",fit:"contain",position:{left:0,top:0,width:1280,height:720}});
  };
  const caption=(s,name,words,x,y,w,h,size,bold=true,color=ink)=>{
    if (name==="Title"||name==="Subtitle") assert.ok(!/[.。]$/.test(words));
    const t=s.shapes.add({geometry:"textbox",name,position:{left:x,top:y,width:w,height:h},
      fill:"none",line:none});
    t.text=words;
    t.text.style={typeface:font,fontSize:size+"pt",bold,color,insets:0,
        wrap:"none",autoFit:"none",alignment:"left",verticalAlignment:"middle"};
    return t;
  };
  const notes=(s,one,source)=>{ s.speakerNotes.text=makeSpeakerNotesParagraphs({cues:[one],sources:[source]}) };
  const cover=slide();
  await image(cover,0,L("折射彩光的扇形玻璃装置","A fan of refracting glass"));
  caption(cover,"Title","CyberHand",83,248,610,106,60);
  caption(cover,"Subtitle",L("新品发布会","Product launch"),87,357,555,82,42,true,blue);
  caption(cover,"Start",L("今晚 ","Tonight  ")+schedule.after.start,91,472,550,62,25,false);
  notes(cover,L("欢迎大家，今晚的现场演示将在开场五分钟后开始。","Welcome the audience. The live demo starts five minutes after opening."),
    "signups.xlsx, "+times+"!D6:D9");

  const iris=slide();
  await image(iris,1,L("开场片中的玻璃扇叶","Glass fins from the opening film"));
  caption(iris,"Title",L("开场片","Opening film"),65,30,558,82,39);
  notes(iris,L("播放同目录的开场影片。画面结束时，切到下一页。","Cue the opening film. Advance to the signup total as the light settles."),
    L("开场片第 31 帧，opener.mp4","Frame 31 of opener.mp4"));

  const page=slide();
  caption(page,"Title",metric,68,37,610,62,32);
  caption(page,"Total",number(totals.at(-1)),62,89,630,132,86);
  caption(page,"Period",L("近一小时新增","In the last hour"),898,63,320,48,21,false,quiet);
  caption(page,"Increase","+"+number(newPeople.at(-1)),894,109,310,94,51,true,violet);
  const grid={style:"solid",width:1,fill:"#D8E5F3"};
  const labels={typeface:font,fontSize:20,fill:quiet};
  const chart=page.charts.add("area",{
    position:{left:56,top:246,width:1164,height:420},hasLegend:false,
    chartFill:"none",plotAreaFill:"none",chartLine:none,plotAreaLine:none,
    categories:hours,areaOptions:{grouping:"standard"},
    series:[{name:metric,values:totals,valuesFormatCode:"#,##0",
      line:{style:"solid",fill:prism,width:1.5},fill:volume}],
    xAxis:{textStyle:labels,labelOffsetPercent:170,majorGridlines:null,minorGridlines:null,line:grid},
    yAxis:{textStyle:labels,min:0,position:"right",majorUnit:500,numberFormatCode:"#,##0",
      majorGridlines:grid,minorGridlines:null,line:none}
  });
  applyPresentationChartFont(chart,{fontFamily:font});
  const source=L("报名示例，","Sample signups, ")+"signups.xlsx, "+table+"!A1:C13";
  notes(page,L("16 点至 17 点有 410 人报名，是相邻两个整点之间增幅最大的一小时。",
       "More people signed up between 4 and 5 PM than in any other full hour shown."),source);

  const end=slide();
  await image(end,2,L("玻璃扇叶聚合","Glass fins converging"));
  caption(end,"Title",L("现场提问","Questions"),72,250,610,115,61);
  caption(end,"Subtitle",L("欢迎举手","Raise a hand"),76,382,615,84,37,true,blue);
  notes(end,L("邀请观众说一件想交给 CyberHand 的工作。","Ask the audience what they would like to try with CyberHand."),L("开场片第 100 帧，opener.mp4","Frame 100 of opener.mp4"));

  const candidatePath=path.join(draft,"draft.pptx");
  const finalPath=path.join(output,"launch.pptx");
  const raw=path.join(draft,"camera.pptx");
  await (await PresentationFile.exportPptx(ppt)).save(raw);
  const part=await bindData(raw,candidatePath,cfg,source);
  await finalizePresentation({
    workspaceDir,candidatePath,finalPath,pythonExecutable:RUNTIME_PYTHON,fontPolicy,
    integrityValidatorPath:tool("inspect_presentation_package_integrity.py"),
    layoutValidatorPath:tool("inspect_presentation_layout_geometry.py"),
    layoutArgs:["--expected-slide-size-emu","12192000,6858000","--validate-bullet-geometry"],
    explicitTotalSlideCount:4,requiredNativeTableOwnerSlides:[],requiredNativeChartOwnerSlides:[3],
    requiredEmbeddedWorkbookChartOwnerSlides:[3],
    verifyArtifactToolImport:true,receiptPath:path.join(draft,"deck-validation.json")
  });
  const printed=await PresentationFile.importPptx(await FileBlob.load(finalPath));
  assert.equal(printed.slides.items.length,4);
  for(const [i,s] of printed.slides.items.entries()) {
    await savePNG(path.join(draft,"page-"+(i+1)+".png"),
      await printed.export({slide:s,format:"png",scale:1}));
  }
  const lines=printed.slides.items[2].charts.items;
  assert.equal(lines.length,1);
  assert.deepEqual(lines[0].series.items[0].values,totals);
  console.log(cfg.lang,"deck",part,finalPath);
}

async function workbook(cfg) {
  const {table,times,font,output,draft}=cfg;
  const book=Workbook.create({defaultFont:font});
  book.worksheets.add(table);
  book.worksheets.add(times);
  signups(book,cfg);
  scheduleSheet(book,cfg);
  book.recalculate();
  const file=path.join(output,"signups.xlsx");
  await (await SpreadsheetFile.exportXlsx(book)).save(file);
  const actual=await SpreadsheetFile.importXlsx(await FileBlob.load(file));
  const data=actual.worksheets.getItem(table), schedule=actual.worksheets.getItem(times);
  assert.deepEqual(actual.worksheets.items.map(w=>w.name),[table,times]);
  const checks=[];
  for(const [sheet,range,bounds] of [[data,"A1:C13","A1:P16"],[schedule,"B5:D12","A1:G15"]]) {
    checks.push((await actual.inspect({kind:"table",sheetId:sheet.name,range,
        include:"values,formulas",tableMaxRows:13,tableMaxCols:3})).ndjson);
    await savePNG(path.join(draft,sheet===data?"data.png":"time.png"),
      await actual.render({sheetName:sheet.name,range:bounds,scale:1,format:"png"}));
  }
  const error=/#REF!|#DIV\/0!|#VALUE!|#NAME\?|#N\/A|#NUM!|#NULL!|#SPILL!|#CALC!/;
  const scan=await actual.inspect({kind:"match",searchTerm:error.source,options:{useRegex:true,maxResults:50}});
  await fs.writeFile(path.join(draft,"checks.txt"),checks.join("\n")+"\n"+scan.ndjson);
  assert.doesNotMatch(checks.join(""),error);
  assert.doesNotMatch(scan.ndjson,error);
  const lookup=(sheet,pos)=>sheet.getRange(pos).values[0][0];
  const sum=()=>data.getRange("C2:C13").values.flat();
  const minutes=col=>schedule.getRange(col+"6:"+col+"9").values.flat().map(v=>Math.round(1440*v));
  assert.deepEqual(sum(),totals);
  assert.deepEqual(data.getRange("B2:B13").values.flat(),newPeople);
  assert.deepEqual(data.getRange("A2:A13").values.flat().map(v=>Math.round(v*24)),hours.map(t=>+t.split(":")[0]));
  assert.deepEqual(minutes("C"),[1080,1110,1140,1145]);
  assert.deepEqual(minutes("D"),[1080,1170,1200,1205]);
  assert.equal(data.charts.items.length,1);
  const chart=data.charts.items[0];
  assert.equal(chart.series.items.length,1);
  assert.match(chart.series.items[0].formula,/\$?C\$?2:\$?C\$?13$/);
  assert.match(chart.series.items[0].categoryFormula,/\$?A\$?2:\$?A\$?13$/);
  for(const [i,[formula]] of data.getRange("C2:C13").formulas.entries())
    assert.ok(formula.includes("B"+(i+2)));
  // Work on the re-imported file only. No test data is saved to the ZIP.
  for (const [value,expected] of [[0,2480-newPeople[5]],[null,""],[-1,""],[101,2480-newPeople[5]+101],[newPeople[5],2480]]) {
    data.getRange("B7").values=[[value]];
    actual.recalculate();
    assert.equal(lookup(data,"C13"),expected,"Change at B7, value "+value);
    assert.equal(lookup(data,"C6"),totals[4]);
  }
  schedule.getRange("D8").values=[[21/24]];
  actual.recalculate();
  assert.deepEqual(minutes("D"),[1080,1230,1260,1265]);
  schedule.getRange("D8").values=[[null]];
  actual.recalculate();
  assert.equal(lookup(schedule,"D7"),"");
  assert.equal(lookup(schedule,"D9"),"");
  schedule.getRange("D8").values=[[20/24]];
  actual.recalculate();
  assert.deepEqual(minutes("D"),[1080,1170,1200,1205]);
  console.log(cfg.lang,"workbook",sum().join(),minutes("D").join());
}

async function main() {
  for(const lang of ["zh","en"]) {
    const cfg=settings(lang);
    await fs.mkdir(cfg.draft,{recursive:true});
    await fs.mkdir(cfg.output,{recursive:true});
    await workbook(cfg);
    await deck(cfg);
    await fs.writeFile(path.join(cfg.draft,"verification.json"),JSON.stringify({verified:true,hours,totals}));
  }
}
await main();
