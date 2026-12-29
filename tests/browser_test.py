"""Run the embedded test runner with an empty PATH and disposable projects.

Set CH_TEST_BROWSER, CH_TEST_FIREFOX and CH_TEST_WEBKIT to include the
corresponding real browsers. Configuration, fixtures and HTTP-only tests
do not require any browser installation. Set CH_TEST_ELECTRON to the
runtime executable to include the disposable Electron app.
"""

import http.client
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit
from xml.etree import ElementTree
from zipfile import ZipFile


class Server(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if hasattr(self.server, "events"):
            self.server.events.append(self.path)
        self.send_response(200)
        self.send_header("Set-Cookie", "visited=yes; Path=/")
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps({
            "path": self.path, "cookie": self.headers.get("Cookie"),
            "header": self.headers.get("X-Project")
        }).encode())


def check(exe, root, server):
    home = root / "settings"
    home.mkdir()
    env = dict(os.environ, CYBERHAND_HOME=str(home), PATH="")
    origin = f"http://127.0.0.1:{server.server_port}"

    def write(name, code):
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(code, encoding="utf-8")

    def run(folder, *args, fail=False):
        result = subprocess.run([exe, "test", *args], cwd=root / folder,
                                capture_output=True, env=env, timeout=90)
        assert result.stdout, (args, result.returncode, result.stderr)
        data = json.loads(result.stdout)
        assert (result.returncode != 0) == fail == (data.get("status") == "error"), (args, data)
        return data

    # Log ordinals survive filters, and attachment names from another host
    # never select an output path. This path also works without a browser.
    trace_file = root / "example.zip"
    with ZipFile(trace_file, "w") as z:
        events = [
            {"type": "context-options", "version": 10, "monotonicTime": 10, "browserName": "firefox"},
            {"type": "before", "callId": "call@1", "title": "Begin", "startTime": 11},
            {"type": "after", "callId": "call@1", "endTime": 12},
            {"type": "action", "callId": "call@2", "title": "Check value", "startTime": 13, "endTime": 20,
             "error": {"message": "mismatch"}, "attachments": [
                 {"name": "../test.txt", "file": "resources/value.txt", "contentType": "text/plain"},
                 {"name": "unavailable", "path": str(trace_file), "contentType": "text/plain"}]},
            {"type": "stderr", "text": "details", "timestamp": 13},
            {"type": "aria-snapshot", "callId": "call@2", "phase": "before", "text": "- button Save"},
            # Text and elements are indexed in postorder. The repeated
            # label belongs to this frame even when a sibling intervenes.
            {"type": "frame-snapshot", "snapshot": {
                "callId": "call@2", "phase": "before", "frameId": "main", "isMainFrame": True,
                "html": ["HTML", {}, ["BODY", {}, ["H1", {}, "Editor"], ["BUTTON", {}, "Save"]]]}},
            {"type": "frame-snapshot", "snapshot": {
                "callId": "call@2", "phase": "before", "frameId": "other", "isMainFrame": False,
                "html": ["HTML", {}, "Sibling"]}},
            {"type": "frame-snapshot", "snapshot": {
                "callId": "call@2", "phase": "after", "frameId": "main", "isMainFrame": True,
                "html": ["HTML", {}, ["BODY", {}, [[1, 1]], ["BUTTON", {"onclick": "alert(1)"}, "Saved"],
                         ["INPUT", {"checked": "", "__playwright_checked_": "false", "__playwright_value_": "edit"}],
                         ["SCRIPT", {}, "document.title='active'"]]]}},
            {"type": "frame-snapshot", "snapshot": {
                "callId": "call@1", "phase": "after", "frameId": "main", "html": [[0, 0]]}},
        ]
        z.writestr("trace.trace", "\n".join(map(json.dumps, events)))
        z.writestr("trace.stacks", json.dumps({"files": ["test.ts"], "stacks": [[2, [[0, 7, 2]]]]}))
        z.writestr("resources/value.txt", "test data")
    def trace(*args, fail=False, owner="left"):
        r = subprocess.run([exe,"trace","--controller",owner,*args], cwd=root, env=env,
                           capture_output=True, timeout=10)
        assert (r.returncode != 0) == fail, r
        return json.loads(r.stdout)
    assert trace("open",trace_file)["summary"]["actions"]["failed"] == 1
    trace("summary",owner="right",fail=True)
    assert trace("actions","--grep=check","--errors-only","--json")[0]["ordinal"] == 2
    assert trace("action","call@2")["stack"][0]["line"] == 7
    assert trace("console","--stdio")["console"][0]["text"] == "details"
    output = Path(trace("attachment","1")["path"])
    assert output.parent.name == ".playwright-cli" and output.read_bytes() == b"test data"
    trace("attachment","1","--output",output,fail=True)
    trace("attachment","2",fail=True)
    assert trace("snapshot", "2")["result"] == "- button Save"
    trace("snapshot", "1", "--phase=after", fail=True)
    trace("snapshot", "2", "goto", origin, fail=True)
    if os.environ.get("CH_TEST_BROWSER"):
        result = trace("snapshot", "2", "--phase=after", "--executable", os.environ["CH_TEST_BROWSER"],
                       "eval", """() => [document.title, document.querySelector('h1').textContent,
                          document.querySelector('button').textContent, document.querySelector('button').onclick,
                          document.querySelector('input').value, document.querySelector('input').checked]""")
        assert result["result"] == ["", "Editor", "Saved", None, "edit", False], result
    trace("close")
    trace("summary",fail=True)
    assert trace("--trace",trace_file,"summary")["errors"]["total"] == 2
    print("Offline trace queries, selection isolation and attachment exports passed.")

    # Only explicit input selects a local path. Replacing an archive
    # invalidates all outstanding links even when ordinals coincide.
    viewer = subprocess.Popen([exe, "show-trace", trace_file, "--no-open", "--timeout=15000"],
                              cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    url = urlsplit(json.loads(viewer.stdout.readline())["url"])
    def view(path, body=None, status=200, origin=None):
        conn = http.client.HTTPConnection(url.hostname, url.port, timeout=5)
        try:
            conn.request("POST" if body is not None else "GET", url.path + path, body,
                         {"Origin": origin or f"http://{url.netloc}"})
            response = conn.getresponse()
            assert response.status == status, (path, response.status)
            return response.read()
        finally:
            conn.close()
    try:
        assert b"Trace viewer" in view("")
        markup = view("1/dom/2/after")
        assert b"Editor" in markup and b"Saved" in markup
        assert b"onclick" not in markup and b"document.title" not in markup
        assert view("1/attachment/1") == b"test data"
        view("open", b"bad", 403, "https://example.invalid")
        view("open", b"bad", 400)
        assert json.loads(view("open", trace_file.read_bytes()))["version"] == 2
        view("1/overview", status=404)
        assert len(json.loads(view("2/overview"))["actions"]) == 2
    finally:
        view("close", b"")
        assert viewer.wait(timeout=5) == 0
    print("Trace viewer, passive DOM, origin checks and recording isolation passed.")

    # UI requests select from the current catalog. An interrupted run
    # must release the active worker and return the viewer to idle.
    write("ui/example.spec.ts", """
        import { test, expect } from '@playwright/test'
        test("quick", async ({}, info) => await info.attach("check", {body:"ok"}))
        test("slow", async () => await expect.poll(() => false, {timeout:30000}).toBe(true))
    """)
    viewer = subprocess.Popen([exe, "test", "--ui", "--ui-no-open", "--ui-timeout=25000"],
                              cwd=root / "ui", env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    url = urlsplit(json.loads(viewer.stdout.readline())["url"])
    def wait_for(predicate):
        until = time.monotonic() + 7
        while True:
            state = json.loads(view("status"))
            if predicate(state):
                return state
            assert time.monotonic() < until, state
            time.sleep(.05)
    def idle():
        return wait_for(lambda state: not state["busy"])
    try:
        cases = {t["title"]: t["id"] for t in idle()["tests"]}
        view("run", b'["absent"]', 400)
        view("run", json.dumps([cases["quick"]]).encode())
        assert idle()["summary"]["expected"] == 1
        item = json.loads(view("case/" + cases["quick"]))
        assert view("file/" + item["files"][0]["id"]) == b"ok"
        view("run", json.dumps([cases["slow"]]).encode())
        wait_for(lambda state: any(t["status"] == "running" for t in state["tests"]))
        view("stop", b"")
        assert idle()["summary"]["result"] == "interrupted"
    finally:
        view("close", b"")
        assert viewer.wait(timeout=5) == 0
    print("Test UI selection, artifacts and stop passed.")

    write("reports/playwright.config.ts", """
        export default {projects:[{name:"team"}],reporter:[
            ["html",{outputFolder:"site",title:"A < B",doNotInlineAssets:true}],
            ["json",{outputFile:"data/run.json"}],
            ["junit",{outputFile:"data/run.xml",suiteName:"Custom & suite",includeProjectInTestName:true}]
        ]}
    """)
    write("reports/results.spec.ts", """
        import {test} from '@playwright/test'
        test.describe("sample",()=>test("item",async ({},info)=>{
            await info.attach("evidence",{body:"saved"})
        }))
    """)
    r = run("reports")
    page=(root/"reports/site/index.html").read_text(encoding="utf-8")
    assert "A &lt; B" in page and "assets/" in page and "<style>" not in page
    assert any(f.read_bytes()==b"saved" for f in (root/"reports/site/data").glob("*.txt"))
    parsed=json.loads((root/"reports/data/run.json").read_bytes())
    assert parsed["stats"]["expected"] == 1 and parsed["stats"]["startTime"].endswith("Z")
    spec=parsed["suites"][0]["suites"][0]["specs"][0]
    assert spec["title"]=="item" and spec["tests"][0]["projectName"]=="team"
    assert spec["tests"][0]["results"][0]["startTime"].endswith("Z")
    xml=ElementTree.parse(root/"reports/data/run.xml").getroot()
    assert xml.get("name")=="Custom & suite" and xml.find("testcase").get("name").startswith("[team]")
    assert "ATTACHMENT" in xml.findtext("testcase/system-out")
    print("Configured JSON, HTML and JUnit paths, timestamps and suites passed.")

    write("shards/playwright.config.ts", """
        export default {reporter:[["blob",{outputDir:"bundles"}]], workers:1}
    """)
    for letter in ("a","b"):
        write("shards/"+letter+".spec.ts", """
            import {test} from '@playwright/test'
            test.describe("suite",()=>{
                test("case", async ({},info)=>{
                    await test.step("outer",async ()=>{
                        await test.step("inner",async step=>await step.attach("proof",{body:"saved"}))
                    })
                })
                test.skip("later",()=>{})
            })
        """)
    for i in (1,2):
        shard=run("shards","--shard="+str(i)+"/2")
        with ZipFile(shard["reports"]["blob"]) as z:
            events=[json.loads(line) for line in z.read("report.jsonl").splitlines()]
            assert events[0]["params"]["version"] == 2
            assert events[0]["params"]["shard"]["current"] == i
            assert any(name.startswith("resources/") for name in z.namelist())
    def merge(folder):
        result=subprocess.run([exe,"merge-reports","--reporter=json,junit,html",folder],
                              cwd=root/"shards",capture_output=True,env=env,timeout=30)
        return json.loads(result.stdout)
    data=merge("bundles")
    assert data["merged"] == 2 and data["expected"] == 2 and data["skipped"] == 2,data
    for case in data["tests"]:
        if case["outcome"] == "expected":
            attempt=case["results"][0]
            inner=attempt["steps"][1]
            assert inner["titlePath"] == ["outer","inner"]
            assert Path(inner["attachments"][0]["path"]).read_bytes() == b"saved"
    # A report can refer only to members of its own archive. Never
    # resolve a claimed artifact against the reader's working directory.
    bad=root/"shards/bad"
    bad.mkdir()
    attach=next(e for e in events if e["method"]=="onAttach")
    attach["params"]["attachments"][0]["path"]="../playwright.config.ts"
    with ZipFile(bad/"report.zip","w") as z:
        z.writestr("report.jsonl","\n".join(json.dumps(e) for e in events))
    assert "invalid resource member" in merge("bad")["error"]
    print("Blob shards, nested steps, restored attachments and input boundaries passed.")

    write("steps/playwright.config.ts","""export default {workers:1,
        reporter:[["./see.ts",{outputFile:"live.txt"}],["blob"]]}""")
    write("steps/see.ts","""
        export default class {
            printsToStdio(){return false}
            onStepBegin(test,result,s){
                console.log("step",s.title,s.params?.item?.sku,s.subtitle)
            }
            onStepEnd(test,result,s){
                console.log("end",s.title,s.error?.location?.line,
                            s.error?.snippet?.includes("helper"))
            }
            onTestEnd(test,result){
                console.log("done",test.title,result.error?.location?.line,
                            result.error?.snippet?.includes("^"))
            }
        }
    """)
    write("steps/case.spec.ts","""import { test } from '@playwright/test'
    async function helper() {
        await test.step("part",async()=>{
            throw new Error("inside helper")
        })
    }
    test("box", async()=>{
        const params={item:{sku:7}}
        await test.step("outer", async()=>{params.item.sku=8;await helper()}, {box:true,params,subtitle:"item 7"})
    })
    test("normal", async()=>{
        await helper()
    })
    """)
    data=run("steps",fail=True)
    logs=(root/"steps/live.txt").read_text()
    assert "step outer 7 item 7" in logs and "done box 9 true" in logs, logs
    assert "end part 9 true" in logs and "end part 4 true" in logs and "done normal 4 true" in logs
    write("steps/merge.ts","""export default {reporter:[["./see.ts",{outputFile:"replay.txt"}]]}""")
    result=subprocess.run([exe,"merge-reports","-c","merge.ts","blob-report"],cwd=root/"steps",
                              capture_output=True,env=env,timeout=30)
    assert result.returncode!=0 and json.loads(result.stdout)["result"]=="failed"
    assert (root/"steps/replay.txt").read_text()==logs
    assert b"unexpected" in result.stderr, result.stderr
    print("Step metadata, boxed errors and snippets through reporter replay passed.")

    write("custom/playwright.config.ts","""
        export default {workers:1,reporter:[["./summary.ts",{outputFile:"result.txt"}],["blob"]]}
    """)
    write("custom/summary.ts","""
        import type { Reporter } from "@playwright/test/reporter"
        export default class Summary implements Reporter {
            constructor(opts){this.file=opts.outputFile}
            async preprocess({suite,testRun}){
                const cases=suite.allTests()
                console.log("select",cases.length,testRun.mode(cases[0].parent))
                testRun.exclude(cases[0])
                testRun.fail(cases[1],"known problem")
                testRun.fixme(cases[3],"pending")
                testRun.skipSharding()
            }
            onBegin(config,suite){console.log(this.file,suite.allTests().length)}
            onTestBegin(test,result){console.log("start",test.title,result.startTime instanceof Date)}
            onStepBegin(test,result,step){console.log(step.titlePath().join("/"))}
            onStdOut(text,test,result){console.log("stdout",text.trim())}
            onStdErr(text,test,result){console.log("stderr",text.trim())}
            onStepEnd(test,result,step){console.log("finish",step.title,step.attachments.length)}
            onTestEnd(test,result){console.log("end",test.title,test.outcome(),test.ok())}
            async onEnd(result){
                console.log(result.status)
                if(this.file==="merged.txt")return {status:"failed"}
            }
            async onExit(){console.log("exit")}
        }
    """)
    write("custom/a.spec.ts","""
        import {test} from "@playwright/test"
        test.describe.serial("suite",()=>{
            test("excluded",()=>{throw Error("excluded")})
            test("known",()=>{throw Error("known")})
            test("steps",async()=>{
                await test.step("outer",async()=>{
                    console.log("hello")
                    console.warn("warning")
                    await test.step("inner",async s=>await s.attach("proof",{body:"ok"}))
                })
            })
            test("later",()=>{throw Error("should skip")})
        })
    """)
    data=run("custom","--shard=2/2","--add-reporter=perfetto")
    timeline=json.loads(Path(data["reports"]["perfetto"]).read_bytes())["traceEvents"]
    slices=[e for e in timeline if e["ph"]=="X"]
    assert [e["name"] for e in slices]==["known","steps","outer","inner","later"]
    assert slices[2]["ts"]<=slices[3]["ts"] and slices[2]["dur"]>=slices[3]["dur"]
    assert data["expected"]==2 and data["skipped"]==1 and data["total"]==3,data
    events=Path(data["reports"]["custom-1"]).read_text().splitlines()
    assert events[:3]==["select 4 serial","result.txt 3","start known true"]
    assert "end known expected true" in events and "end later skipped true" in events
    assert events[events.index("outer"):][:5]==["outer","stdout hello","stderr warning",
                                              "outer/inner","finish inner 1"]
    assert events[-2:]==["passed","exit"]
    write("custom/merge.ts","""
        export default {reporter:[["./summary.ts",{outputFile:"merged.txt"}]]}
    """)
    result=subprocess.run([exe,"merge-reports","-c","merge.ts","blob-report"],
                          cwd=root/"custom",capture_output=True,env=env,timeout=30)
    assert result.returncode!=0 and json.loads(result.stdout)["result"]=="failed"
    replay=(root/"custom/merged.txt").read_text().splitlines()
    assert replay[0]=="merged.txt 3" and "finish inner 1" in replay and replay[-1]=="exit"
    write("custom/isolation.ts","""
        export default class {onBegin(){tools.browser({action:"open"})}}
    """)
    assert "reporter" in run("custom","--list","--reporter=./isolation.ts",fail=True)["error"]
    print("Reporter selection, live callbacks, isolated output and offline replay passed.")

    write("fixtures/playwright.config.ts", """
        import {defineConfig} from '@playwright/test'
        export default defineConfig({testDir: './tests', workers:2, use:{fruit:'fig'},
            projects:[{name:'east'},{name:'west'}]})
    """)
    write("fixtures/tests/group.spec.ts", """import { test as base, expect, mergeTests, mergeExpects } from '@playwright/test'
type Data = { thing:string, fruit:string, seed:string }
const log=[]
const a=base.extend<Data>({
    fruit:['apple',{option:true}],
    seed:[async ({},use,info)=>{log.push(info.project.name);await use('A');log.push('done')},{scope:'worker'}],
    thing:async ({seed,fruit},use)=>{log.push('thing');await use(seed+fruit);log.push('drop')},
    automatic:[async ({},use)=>{log.push('auto');await use();log.push('after')},{auto:true}]
})
const b=base.extend({count:2})
const test=mergeTests(a,b).extend({thing:async({thing},use)=>await use(thing+'!')})
const check=mergeExpects(expect.extend({toBeTwo(n){return {pass:n===2,message:()=>'expected two'}}}))
test.beforeAll(({seed})=>log.push(seed))
test.beforeEach(()=>log.push('beforeEach'))
test.afterEach(()=>log.push('afterEach'))
test('first', {tag:'@a'}, async ({thing:t,count},info)=>{
    expect(t).toBe('Afig!')
    expect(log).toEqual([info.project.name,'A','auto','beforeEach','thing'])
    const result:number=await test.step('step',async step=>{
        await step.attach('bytes',{body:new Uint8Array([0,255])})
        return count
    })
    check(result).toBeTwo()
    await test.step.skip('later',()=>{throw Error('must skip')})
})
test('next <script>alert(0)</script>',({thing},info)=>{
    expect(thing).toBe('Afig!')
    expect(log.slice(5)).toEqual(['afterEach','drop','after','auto','beforeEach','thing'])
    expect(info.titlePath[0]).toBe('group.spec.ts')
})
test.describe.skip('disabled',()=>test('not run',()=>{throw Error('must skip')}))
""")
    r = run("fixtures", "--list", "--project=e*", "--grep=@a")
    assert r["total"] == 1 and r["tests"][0]["line"] == 16, r
    assert not (root / "fixtures/test-results").exists()
    r = run("fixtures", "group.spec.ts:16", "--list", "--reporter=json")
    assert r["total"] == 2 and r["listed"]
    inventory=json.loads(Path(r["reports"]["json"]).read_bytes())
    assert inventory["skipped"]==2 and all(not case["results"] for case in inventory["tests"])
    r = run("fixtures", "--reporter=html,junit,json")
    assert (r["expected"], r["skipped"]) == (4, 2), r
    html = Path(r["reports"]["html"]).read_text(encoding="utf-8")
    assert "<script>" not in html and "&lt;script&gt;" in html
    assert len(ElementTree.parse(r["reports"]["junit"]).findall("testcase")) == 6
    assert json.loads(Path(r["reports"]["json"]).read_bytes())["tests"] == r["tests"]
    attempts = [t["results"][0] for t in r["tests"]]
    assert attempts[0]["workerIndex"] == attempts[1]["workerIndex"] != attempts[3]["workerIndex"]
    assert {a["parallelIndex"] for a in attempts} == {0, 1}
    for attempt in attempts[::3]:
        assert any(s.get("category")=="fixture" and s.get("subtitle")=="teardown" for s in attempt["steps"])
        assert any(s.get("category")=="hook" and s["title"]=="beforeEach" for s in attempt["steps"])
        steps = [s for s in attempt["steps"] if s.get("category","test.step")=="test.step"]
        assert [s["status"] for s in steps] == ["passed", "skipped"]
        assert Path(steps[0]["attachments"][0]["path"]).read_bytes() == bytes([0, 255])
    print("TypeScript, collection, projects, hooks, fixture teardown, attachments and reports passed.")

    write("modules/playwright.config.js", """import {defineConfig} from '@playwright/test'
import options from './settings.js'
export default defineConfig(options)""")
    write("modules/settings.ts", "export default {testDir:'./specs',use:{fruit:'pear'}}")
    write("modules/shared/state.ts", """import {again} from './index'
export let visits:number=0
export function count(){return ++visits}
export const {value:repeat}={value:()=>again()}
export default 'count'""")
    write("modules/shared/index.ts", """import {test as base} from 'playwright/test'
import * as state from './state'
export * from './state'
export {default as label} from './state.js'
export {expect as assert} from '@playwright/test'
export const test=base.extend({fruit:['apple',{option:true}]})
export function again(){return state.count()}
export async function check(){await test.step('helper',()=>{})}""")
    write("modules/specs/fruit.spec.js", """import {
    test, assert, visits, repeat, label, check
} from '../shared'
import {count} from '../shared/state'
test('module',async({fruit})=>{
    assert(fruit).toBe('pear')
    assert(count()).toBe(1)
    assert(repeat()).toBe(2)
    assert({visits,label}).toEqual({visits:2,label:'count'})
    assert(((visits)=>visits)(12)).toBe(12)
    await check()
})""")
    r = run("modules", "fruit.spec.js:5")
    assert r["expected"] == 1, r
    steps = r["tests"][0]["results"][0]["steps"]
    place = next(s["location"] for s in steps if s["title"] == "helper")
    assert Path(place["file"]).name == "index.ts" and place["line"] == 8, place
    write("modules/shared/fail.ts", "export default function(){\n    throw Error('in helper')\n}")
    write("modules/specs/error.spec.js", "import fail from '../shared/fail'; test('error',()=>fail())")
    r = run("modules", "error.spec.js", fail=True)
    assert "fail.ts:2:" in r["tests"][0]["results"][0]["errors"][0]["stack"], r
    write("modules/shared/state.ts", "export * from '../../elsewhere'")
    assert "outside workspace" in run("modules", "--list", fail=True)["error"]
    write("modules/shared/state.ts", "import 'node:fs'")
    assert "unsupported test module" in run("modules", "--list", fail=True)["error"]
    print("Project-local modules, live bindings, re-exports and source locations passed.")

    write("aliases/config/base.json", """{
        // Relative to this file, even when inherited in the project root.
        "compilerOptions":{"paths":{"@lib/*":["../bad/*"],"@lib/pages/*":["../absent/*","../shared/*"],
            "@lib/pages/exact":["../exact.ts"],},}
    }""")
    write("aliases/tsconfig.json", """{"extends":"./config/base","references":[{"path":"./extra"}]}""")
    write("aliases/extra/tsconfig.json", '{"compilerOptions":{"baseUrl":"./src"}}')
    write("aliases/extra/src/shapes/index.ts", "export const circle=3")
    write("aliases/shared/item.ts", "enum Kind { Item=1 }; class Item { constructor(public id: Kind) {} }; export default new Item(Kind.Item).id")
    write("aliases/exact.ts", "export default 2")
    write("aliases/ts/paths.spec.ts", """import item from '@lib/pages/item.js'
import exact from '@lib/pages/exact'
import {circle} from 'shapes'
test('aliases',()=>expect([item,exact,circle]).toEqual([1,2,3]))
""")
    write("aliases/js/jsconfig.json", '{"compilerOptions":{"paths":{"@item":["../shared/item"]}}}')
    write("aliases/js/paths.spec.js", "import x from '@item';test('jsconfig',()=>expect(x).toBe(1))")
    assert run("aliases")["expected"] == 2
    write("aliases/custom.json", """{"compilerOptions":{"allowJs":true,"baseUrl":".",
        "paths":{"@item":["exact"],"@config":["settings"]}}}""")
    write("aliases/settings.ts", "export const folder='./js'")
    write("aliases/playwright.config.ts", "import {folder} from '@config';export default {testDir:folder}")
    write("aliases/js/paths.spec.js", "import x from '@item';test('override',()=>expect(x).toBe(2))")
    assert run("aliases", "--tsconfig", "custom.json")["expected"] == 1
    write("aliases/playwright.config.ts", "export default {testDir:'./js',tsconfig:'custom.json',globalSetup:'./setup'}")
    write("aliases/setup.ts", "import x from '@item';export default ()=>{if(x!==2)throw Error('setup alias')}")
    assert run("aliases")["expected"] == 1
    write("aliases/custom.json", '{"compilerOptions":{"allowJs":true,"paths":{"@item":["../outside"]}}}')
    assert "outside workspace" in run("aliases", "--list", fail=True)["error"]
    write("aliases/custom.json", '{"extends":"./custom"}')
    assert "circular tsconfig" in run("aliases", "--list", fail=True)["error"]
    print("Local tsconfig mappings, references, inherited paths, overrides and boundaries passed.")

    write("built/playwright.config.ts", """const folder:string='compiled'
export default {build:{external:[folder+'/*']},globalSetup:'./compiled/start.js',
    reporter:['./compiled/report.js']}""")
    write("built/tsconfig.json", '{"compilerOptions":{"allowJs":true,"paths":{"@n":["./value.ts"]}}}')
    write("built/value.ts", "export const n:number=3")
    write("built/compiled/chunk.js", "export let value=1;export function next(){value++}")
    write("built/compiled/bundle.mjs", "export {value,next} from './chunk.js'")
    write("built/compiled/start.js", "import {value} from './bundle.mjs';export default ()=>{process.env.START=String(value)}")
    write("built/compiled/report.js", "import {value} from './bundle.mjs';export default class {onBegin(){if(value!==1)throw Error('bad reporter')}}")
    write("built/a.spec.ts", """import {value,next} from './compiled/bundle.mjs'
import {n} from '@n'
test('prebuilt',()=>{
    expect(process.env.START).toBe('1')
    next()
    expect(value+1).toBe(n)
})""")
    assert run("built")["expected"] == 1
    for code,error in [
        ("export const value:number=1", "requires plain JavaScript"),
        ("export {n as value} from '@n'", "unsupported external module"),
        ("export {n as value} from '../value.js'", "cannot resolve external module"),
        ("export {n as value} from '../../value.js'", "outside workspace"),
    ]:
        write("built/compiled/chunk.js", code)
        failed = run("built", "--list", fail=True)
        assert error in failed["error"], failed
    write("built/playwright.config.ts", "export default {build:{external:'*'}}")
    assert "build.external" in run("built", "--list", fail=True)["error"]
    print("External bundles, live imports, setup, reporter and import boundaries passed.")

    write("data/playwright.config.ts", """import settings from './settings.json'
export default {metadata:settings}""")
    write("data/settings.json", '\ufeff{"mode":"fixture"}')
    write("data/items.json", json.dumps({"__proto__":{"marker":7},"raw":"'); throw Error(1);//\u2028\\\"",
                                         "values":[1,2]},ensure_ascii=False))
    write("data/index.ts", """export {default as items} from './items.json' with {type:'json'}""")
    write("data/value.spec.ts", """import data from './items.json' assert {type:'json'}
import {items} from './index'
test('json',({},info)=>{
    expect(info.config.metadata.mode).toBe('fixture')
    expect(data).toBe(items)
    expect(items.values).toEqual([1,2])
    expect(Object.keys(items)).toContain('__proto__')
    expect(items.marker).toBeUndefined()
    expect(items.raw).toContain('throw Error(1)')
})""")
    assert run("data")["expected"] == 1
    write("data/items.json", "{};test('injected',()=>{})")
    assert "invalid JSON module" in run("data","--list",fail=True)["error"]
    write("data/value.spec.ts", "import value from './index' with {type:'json'}")
    assert "expected JSON module" in run("data","--list",fail=True)["error"]
    print("JSON data, attributes, shared identity and inert values passed.")

    write("dynamic/counter.ts", """export const state={calls:0,broken:0}""")
    write("dynamic/lazy.ts", """import {state} from './counter'
state.calls++
await new Promise(resolve=>setTimeout(resolve,10))
export const ready='yes'
export {state}
""")
    write("dynamic/broken.ts", """import {state} from './counter'
state.broken++
throw Error('broken module')""")
    write("dynamic/info.json", '{"name":"json"}')
    write("dynamic/lazy.spec.ts", """import {state} from './counter'
test('dynamic',async()=>{
    expect(state.calls).toBe(0)
    const [a,b]=await Promise.all([import('./lazy'),import('./lazy.js')])
    expect(a.ready).toBe('yes')
    expect(b).toBe(a)
    expect(a.state).toBe(state)
    expect(state.calls).toBe(1)
    const {default:info}=await import('./info.json',{with:{type:'json'}})
    expect(info.name).toBe('json')
    const lib=await import('@playwright/test')
    expect(lib.test).toBe(test)
    for(let i=0;i<2;i++){
        try{await import('./broken');throw Error('missing error')}
        catch(e){expect(e.message).toContain('broken module')}
    }
    expect(state.broken).toBe(1)
})""")
    assert run("dynamic")["expected"] == 1
    for source, error in [("name", "literal project module"), ("'../missing'", "outside workspace"),
                          ("'node:fs'", "unsupported test module")]:
        write("dynamic/lazy.spec.ts", "test('no loader',()=>import(" + source + "))")
        failed=run("dynamic", "--list", fail=True)
        assert error in failed["error"],failed
    print("Dynamic imports, parallel initialization, cached failures and dependency scope passed.")

    write("common/playwright.config.cjs", """const {defineConfig}=require('@playwright/test')
module.exports=defineConfig({globalSetup:'./setup.cjs',reporter:['./report.cjs']})""")
    write("common/report.cjs", """module.exports=class {onBegin(config,suite){
        if(!suite.allTests().length)throw Error('missing CJS cases')
    }}""")
    write("common/setup.cjs", """module.exports=()=>{process.env.CJS=require('./params.json').mode}""")
    write("common/params.json", '{"mode":"ready"}')
    write("common/counter.cjs", """exports.count=0
exports.label='before'
exports.seen=require('./cycle').label
exports.label='after'
exports.add=()=>++exports.count""")
    write("common/cycle.js", "module.exports={label:require('./counter.cjs').label}")
    write("common/esm.ts", """import {label} from './counter.cjs'
export const getLabel=()=>label
export const asyncFunction=async()=>await Promise.resolve(4)""")
    write("common/cjs.spec.cjs", """const test=require('@playwright/test')
const {expect}=test
const data=require('./params')
test('common',async()=>{
    expect(test.test).toBe(test)
    expect(data.mode).toBe(process.env.CJS)
    expect(__filename).toContain('cjs.spec.cjs')
    expect(__dirname.endsWith('common')).toBe(true)
    const c=require('./counter')
    expect(c.seen).toBe('before')
    expect(require('./cycle').label).toBe('before')
    expect(c.add()).toBe(1)
    expect(require('./counter')).toBe(c)
    const m=await import('./counter')
    expect(m.default).toBe(c)
    expect(m.count).toBe(1)
    expect(require('./esm').getLabel()).toBe('after')
    expect(await require('./esm').asyncFunction()).toBe(4)
    expect((require=>require('node:fs'))(x=>x)).toBe('node:fs')
})""")
    assert run("common")["expected"] == 1
    write("common/esm.ts", "export const n = await Promise.resolve(1)")
    assert "top-level await" in run("common", "--list", fail=True)["error"]
    for source,error in [("target","literal project module"),("'node:fs'","unsupported test module"),
                         ("'../params'","outside workspace")]:
        write("common/cjs.spec.cjs","test('denied',()=>require("+source+"))")
        failed=run("common","--list",fail=True)
        assert error in failed["error"], failed
    print("CommonJS hooks, reporter, cycles, synchronous ES imports, shadowing and scope passed.")

    write("ignore/.gitignore", "generated/\n!generated/keep.spec.ts\n*.slow.spec.ts\n/top.spec.ts\n")
    write("ignore/generated/a.spec.ts", "test('ignored',()=>{})")
    write("ignore/generated/keep.spec.ts", "test('rescued',()=>{})")
    write("ignore/top.spec.ts", "test('top',()=>{})")
    write("ignore/nested/top.spec.ts", "test('nested',()=>{})")
    write("ignore/nested/.gitignore", "!fast.slow.spec.ts\n")
    write("ignore/nested/fast.slow.spec.ts", "test('fast',()=>{})")
    write("ignore/nested/b.slow.spec.ts", "test('slow',()=>{})")
    assert {t["title"] for t in run("ignore", "--list")["tests"]} == {"rescued", "nested", "fast"}
    write("ignore/playwright.config.ts", "export default {testDir:'.'}")
    assert run("ignore", "--list")["total"] == 6
    write("ignore/playwright.config.ts", "export default {testDir:'.',respectGitIgnore:true}")
    assert run("ignore", "--list")["total"] == 3

    # Git creates the disposable fixture. The tested executable still
    # runs with PATH empty, including against a packed historical tree.
    if shutil.which("git"):
        def git(*args):
            return subprocess.run(["git", "-c", "user.name=Tester", "-c", "user.email=test@example.invalid",
                                   "-c", "commit.gpgsign=false", *args], cwd=root / "changed",
                                  check=True, capture_output=True, text=True).stdout.strip()

        write("changed/app/tsconfig.json", '{"compilerOptions":{"paths":{"@fx":["./support/index"]}}}')
        write("changed/app/support/index.ts", "export {value} from './value'")
        write("changed/app/support/value.ts", "export const value=1")
        write("changed/app/from fixture.spec.ts", "import {value} from '@fx';test('fixture',()=>expect(value).toBe(2))")
        write("changed/app/other.spec.ts", "test('other',()=>{})")
        write("changed/app/.gitignore", "ignored.spec.ts\ntest-results/\n")
        git("init", "--quiet")
        git("add", "--", "app")
        git("commit", "--quiet", "-m", "fixture")
        base = git("rev-parse", "HEAD")
        assert run("changed/app", "--list", "--only-changed")["total"] == 0
        write("changed/app/support/value.ts", "export const value=2")
        git("add", "--", "app/support/value.ts")
        assert run("changed/app", "--only-changed")["expected"] == 1
        git("commit", "--quiet", "-m", "fixture update")
        git("repack", "-ad")
        write("changed/app/new.spec.js", "test('new',()=>{})")
        write("changed/app/ignored.spec.ts", "test('ignored',()=>{})")
        write("changed/app/other.spec.ts", "test('edited',()=>{})")
        current = run("changed/app", "--list", "--only-changed")
        assert {test["title"] for test in current["tests"]} == {"new", "edited"}, current
        past = run("changed/app", "--list", "--only-changed=" + base)
        assert {test["title"] for test in past["tests"]} == {"new", "edited", "fixture"}, past
        assert "local Git revision" in run("changed/app", "--only-changed=missing-ref", fail=True)["error"]
        write("changed/app/playwright.config.ts", """export default {projects:[
            {name:'setup',testMatch:'**/prepare.ts',teardown:'clean'},
            {name:'clean',testMatch:'**/clean.ts'},
            {name:'specs',testMatch:'**/*.spec.*',dependencies:['setup']}
        ]}""")
        write("changed/app/prepare.ts", "test('prepare',()=>{})")
        write("changed/app/clean.ts", "test('clean',()=>{})")
        git("add", "--", "app")
        git("commit", "--quiet", "-m", "setup")
        assert run("changed/app", "--list", "--only-changed")["total"] == 0
        write("changed/app/support/value.ts", "export const value=2\n")
        planned=run("changed/app", "--list", "--only-changed")
        assert {test["title"] for test in planned["tests"]} == {"prepare", "fixture", "clean"}, planned
        assert run("changed/app", "--list", "--only-changed", "--no-deps")["total"] == 1
        assert run("changed/app", "--list", "--only-changed", "--shard=2/2")["total"] == 0
        print("Working tree, staged fixture, ignored file and historical revision selection passed.")

        # Reports can be shared outside the checkout. Both the Git
        # grant and the configuration root constrain what is recorded.
        folder = "changed/meta"
        write("changed/outside.txt", "initial\n")
        write(folder + "/tracked.txt", "first\n")
        git("add", "--", "outside.txt", "meta")
        git("commit", "--quiet", "-m", "metadata base")
        parent = git("rev-parse", "HEAD")
        write("changed/outside.txt", "excluded outside commit\n")
        write(folder + "/tracked.txt", "second\n")
        git("add", "--", "outside.txt", "meta")
        git("commit", "--quiet", "-m", "metadata head", "-m", "additional detail")
        head = git("rev-parse", "HEAD")
        write(folder + "/playwright.config.ts", """export default {
            captureGitInfo:{commit:true,diff:true},metadata:{marker:42},
            globalSetup:'./hook.js',reporter:['json']}""")
        write(folder + "/hook.js", """export default config=>{
            process.env.CAPTURED=String(config.metadata.gitDiff?.length)
        }""")
        write(folder + "/git.spec.js", """test('config',({},info)=>{
            expect(String(info.config.metadata.gitDiff?.length)).toBe(process.env.CAPTURED)
            expect(info.config.metadata.marker).toBe(42)
        })""")

        def metadata(*args):
            result = run(folder, *args)
            return json.loads(Path(result["reports"]["json"]).read_bytes())["config"]["metadata"]

        assert metadata() == {"marker": 42}
        grant = "--allow-git-info"
        published = metadata(grant, "--add-reporter=blob")
        commit = published["gitCommit"]
        assert commit["hash"] == head and head.startswith(commit["shortHash"])
        assert commit["subject"] == "metadata head" and "additional detail" in commit["body"]
        assert commit["author"]["email"] == "test@example.invalid"
        assert commit["committer"]["time"] == int(git("log", "-1", "--format=%ct")) * 1000
        assert "+second" in published["gitDiff"] and "outside" not in published["gitDiff"]
        merge_result = subprocess.run([exe, "merge-reports", "--reporter=json", "blob-report"],
                                      cwd=root / folder, env=env, capture_output=True, check=True, timeout=30)
        merged = json.loads(merge_result.stdout)["reports"]["json"]
        assert json.loads(Path(merged).read_bytes())["config"]["metadata"] == published
        write("changed/outside.txt", "excluded outside dirty\n")
        write(folder + "/tracked.txt", "third\n" + '"\\' * 60000)
        patch = metadata(grant)["gitDiff"]
        assert "+third" in patch and "outside" not in patch and 10000 < len(patch) < 100000

        write(folder + "/playwright.config.ts",
              "export default {metadata:{marker:42},globalSetup:'./hook.js',reporter:['json']}")
        github = {"GITHUB_ACTIONS": "true", "GITHUB_SHA": head, "GITHUB_SERVER_URL": "https://example.invalid",
                  "GITHUB_REPOSITORY": "team/app", "GITHUB_RUN_ID": "5", "GITHUB_EVENT_PATH": "event.json"}
        env.update(github)
        flags = ["--test-env=" + name for name in github]
        write(folder + "/event.json", json.dumps({"pull_request": {"number": 7, "title": "Review",
                                                                    "base": {"sha": parent}}}))
        pr = metadata(grant, *flags)
        assert pr["ci"]["prHref"].endswith("/pull/7") and pr["ci"]["prBaseHash"] == parent
        assert pr["gitCommit"] == commit and pr["gitDiff"] == published["gitDiff"]
        write(folder + "/event.json", "[]")
        no_base = metadata(grant, *flags)
        assert "gitDiff" not in no_base and "prTitle" not in no_base["ci"]
        write(folder + "/event.json", json.dumps({"pull_request": {"number": 8, "base": {"sha": "0"*40}}}))
        assert "gitDiff" not in metadata(grant, *flags)
        write(folder + "/playwright.config.ts", """export default {captureGitInfo:{commit:false,diff:false},
            metadata:{marker:42,ci:{custom:true}},globalSetup:'./hook.js',reporter:['json']}""")
        assert metadata(grant, *flags) == {"marker": 42, "ci": {"custom": True}}
        print("Scoped Git history, bounded patches, CI metadata and offline merge passed.")

    # The same resource can be requested by several projects. A group
    # waiting for a resource must leave capacity for an unrelated one.
    write("tagged/playwright.config.ts","""import {defineConfig} from '@playwright/test'
export default defineConfig({
    tag:['@run','@qa'],grep:/@run/i,globalSetup:'./prepare.js',
    workers:1,expect:{timeout:1500},use:{locale:'en-US'},
    reporter:[['./report.js',{outputFile:'report.txt'}],['json',{outputFile:'result.json'}]],
    projects:[{name:'seed',default:false},{name:'main',dependencies:['seed'],use:{colorScheme:'dark'}}]
},{
    expect:{toHaveScreenshot:{threshold:0.1}},
    projects:[{name:'main',use:{timezoneId:'UTC'}},{name:'spare',default:false}]
})""")
    write("tagged/prepare.js","""export default config=>{
        if(config.filteredProjects.length!==1 || config.filteredProjects[0]!==config.projects[1])
            throw Error("unexpected direct projects")
        if(config.expect.timeout!==1500 || config.expect.toHaveScreenshot.threshold!==0.1)
            throw Error("missing inherited defaults")
    }""")
    write("tagged/report.js","""export default class {
        onBegin(c,s){
            if(c.filteredProjects[0]!==c.projects[1])throw Error("project identity changed")
            console.log(c.tags.join(),s.allTests().map(t=>t.tags.join()).join(" "))
        }
    }""")
    write("tagged/test.spec.ts","""import {test,expect} from '@playwright/test'
test.describe('group @suite',{tag:['@extra','@qa']},()=>{
    test('verify @title',{tag:'@case'},({},info)=>{
        const c=info.config
        expect(c.argv.slice(-2)).toEqual(['--','--run-suffix=trial'])
        expect(c.tags).toEqual(['@run','@qa'])
        expect(c.grep.test('@RUN')).toBe(true)
        expect(info.tags).toEqual(['@run','@qa','@suite','@extra','@qa','@title','@case'])
        expect(c.projects.find(p=>p.name===info.project.name)===info.project).toBe(true)
        expect(c.filteredProjects.map(p=>p.name)).toEqual(['main'])
        const use=c.filteredProjects[0].use
        expect([use.locale,use.colorScheme,use.timezoneId]).toEqual(['en-US','dark','UTC'])
    })
})""")
    tagged=run("tagged","--project=main","--grep=@run","--","--run-suffix=trial")
    assert tagged["expected"]==2,tagged
    tag_list=["@run","@qa","@suite","@extra","@qa","@title","@case"]
    row=(root/"tagged/report.txt").read_text().strip()
    assert row=="@run,@qa "+" ".join([",".join(tag_list)]*2),row
    doc=(root/"tagged/result.json").read_text()
    assert "--run-suffix" not in doc and json.loads(doc)["config"]["tags"]==tag_list[:2]
    write("bad-tag/playwright.config.ts","export default {tag:'wrong'}")
    assert "start with @" in run("bad-tag","--list",fail=True)["error"]
    print("Run tags, combined configs, selected project identity and custom test arguments passed.")

    write("preserve/main.spec.js","""import {test,expect} from '@playwright/test'
test.afterEach(async({},info)=>{
    expect(info.outputDir.startsWith(info.project.outputDir)).toBe(true)
    await info.attach('stamp',{body:info.title+'-'+info.retry})
})
test('good',()=>{})
test.fail('expected failure',()=>{throw Error('expected')})
test('retry',({},info)=>{if(!info.retry)throw Error('once')})
""")
    write("preserve/red/previous.spec.js","throw Error('old output must not run')")
    write("preserve/blue/manual.txt","other run")
    for policy in ["never","failures-only","always"]:
        write("preserve/playwright.config.js","export default "+json.dumps({
            "preserveOutput":policy,"workers":2,"retries":1,
            "reporter":[["blob",{"outputFile":policy+".zip"}],
                        ["junit",{"outputFile":policy+".xml","onlyFailures":True,"addFileAttribute":True}],
                        ["json",{"outputFile":policy+".json","onlyFailures":True}]],
            "projects":[{"name":"r","outputDir":"red"},{"name":"b","outputDir":"blue"}]}))
        data=run("preserve")
        assert data["expected"]==4 and data["flaky"]==2,data
        # Only the failure reports filter tests. The blob keeps all eight attempts.
        filtered=json.loads(Path(data["reports"]["json"]).read_bytes())
        assert filtered["total"]==2 and filtered["stats"]["expected"]==0
        assert len(filtered["suites"][0]["specs"])==1
        cases=ElementTree.parse(data["reports"]["junit"]).findall("testcase")
        assert len(cases)==2 and all(row.get("file")=="main.spec.js" for row in cases)
        assert all("once" in row.findtext("flakyError/stackTrace") for row in cases)
        with ZipFile(data["reports"]["blob"]) as archive:
            bodies=[archive.read(f) for f in archive.namelist() if f.endswith(".txt")]
            contexts=[archive.read(f) for f in archive.namelist() if f.endswith(".md")]
            assert len(contexts)==4 and all(b"# Error details" in text for text in contexts)
            assert len(bodies)==8 and b"retry-0" in bodies and b"good-0" in bodies,bodies
        for test_case in data["tests"]:
            for attempt in test_case["results"]:
                artifact=Path(attempt["attachments"][0]["path"])
                keep=policy=="always" or policy=="failures-only" and test_case["title"]=="retry" and attempt["retry"]==0
                # Rust may report a Windows extended-length path.
                # Compare the existing project directory by identity.
                directory=root/"preserve"/{"r":"red","b":"blue"}[test_case["project"]]
                assert artifact.parents[3].samefile(directory),(artifact,directory)
                assert artifact.exists()==keep and bool(attempt.get("outputDiscarded"))!=keep,attempt
        assert (root/"preserve/blue/manual.txt").read_text()=="other run"
        assert (root/"preserve/red/previous.spec.js").is_file()
    write("preserve/playwright.config.js","export default {preserveOutput:'unspecified'}")
    assert "preserveOutput" in run("preserve",fail=True)["error"]
    print("Per-project output, per-attempt retention, archived attachments and old artifacts passed.")

    write("timing/a.spec.ts","""import {test,expect} from '@playwright/test'
test('one',async({},info)=>{
    expect(info.config.reportSlowTests.max).toBe(1)
    await new Promise(resolve=>setTimeout(resolve,40))
})
test('two',()=>new Promise(resolve=>setTimeout(resolve,40)))
""")
    write("timing/many.spec.js","""test.describe.parallel('concurrent',()=>{
    for(let n=0;n<2;n++)test('parallel '+n,()=>new Promise(resolve=>setTimeout(resolve,120)))
})""")
    write("timing/playwright.config.js","""export default {workers:2,
        reportSlowTests:{threshold:0.5,max:1},reporter:['html','json','blob']}""")
    timed=run("timing")
    total=sum(t["results"][0]["duration"] for t in timed["tests"] if t["titlePath"][0]=="a.spec.ts")
    slow=[{"project":"","file":"a.spec.ts","duration":total}]
    assert timed["slowTestFiles"]==slow,timed
    assert json.loads(Path(timed["reports"]["json"]).read_text(encoding="utf-8"))["slowTestFiles"]==slow
    assert "Slow test files" in Path(timed["reports"]["html"]).read_text(encoding="utf-8")
    write("timing/disabled.js","export default {reportSlowTests:null}")
    result=subprocess.run([exe,"merge-reports","-c","disabled.js","blob-report"],
                          cwd=root/"timing",capture_output=True,env=env,timeout=30)
    assert result.returncode==0 and not json.loads(result.stdout)["slowTestFiles"],result
    print("Slow file totals, parallel exclusion, JSON, HTML and disabled reporting passed.")

    write("locks/playwright.config.js","""export default {workers:4,fullyParallel:true,
        projects:[{name:'one'},{name:'two'}]}""")
    write("locks/test.spec.js","""import {test,expect} from '@playwright/test'
const hold=()=>new Promise(resolve=>setTimeout(resolve,180))
test.describe('inherited',{lock:'outer'},()=>{
    test.describe.configure({lock:['outer','shared']})
    test.describe.configure({lock:'more'})
    test('first',{lock:['mine','shared']},async({},info)=>{
        expect(info.locks).toEqual(['mine','shared','outer','more'])
        await hold()
    })
})
test('second',{lock:'shared'},hold)
test('free',async({},info)=>{expect(info.locks).toEqual([]);await hold()})
test('alone',{lock:'-exclusive-'},hold)
""")
    locked=run("locks")
    assert locked["expected"]==8,locked
    intervals=[]
    for case in locked["tests"]:
        row=case["results"][0]
        start=row["startTime"]
        intervals.append((start,start+row["duration"],set(case["locks"])))
    assert all(other>=end or start>=stop or not (names&extras or "-exclusive-" in names|extras)
               for i,(start,end,names) in enumerate(intervals)
               for other,stop,extras in intervals[i+1:]),intervals
    assert len({case["results"][0]["parallelIndex"] for case in locked["tests"]})>=2
    write("locks/invalid.spec.js","test('bad',{lock:1},()=>{})")
    assert "details.lock" in json.dumps(run("locks","--list",fail=True))
    print("Named test locks, inheritance, cross-project exclusion and exclusive execution passed.")

    write("strategy/a.spec.js","""import {test,expect} from '@playwright/test'
test('a',async({request},info)=>{
    await request.get('/a'+info.retry)
    expect(info.retry).toBe(2)
})
test('later',async({request},info)=>{await request.get('/later'+info.retry)})
""")
    write("strategy/b.spec.js","""import {test,expect} from '@playwright/test'
test('b',async({request},info)=>{
    await request.get('/b'+info.retry)
    expect(info.retry).toBe(2)
})
""")
    for strategy in ("deferred","isolated"):
        server.events=[]
        write("strategy/playwright.config.js","export default "+json.dumps({
            "retryStrategy":strategy,"workers":1,"retries":2,"use":{"baseURL":origin}}))
        report=run("strategy")
        assert report["flaky"]==2 and report["expected"]==1,report
        assert server.events==["/a0","/later0","/b0","/a1","/b1","/a2","/b2"],server.events
        if strategy=="isolated":
            a,b=(report["tests"][i]["results"][-1] for i in [0,2])
            assert a["workerIndex"]==b["workerIndex"],report
    write("strategy/playwright.config.js","export default {retryStrategy:'unknown'}")
    assert "retryStrategy" in json.dumps(run("strategy",fail=True))
    print("Deferred retries, untouched tests, isolated worker and retry rounds passed.")

    write("defer/playwright.config.js","""export default {workers:3,retries:1,retryStrategy:"isolated",
      projects:[{name:"pre",testMatch:"**/setup.spec.js"},{name:"prod",testMatch:"**/other.spec.js",dependencies:["pre"]}]}""")
    write("defer/setup.spec.js","""import {test,expect} from '@playwright/test'
test.describe.serial("setup",()=>{
    let n=0
    test('start',()=>{n++})
    test('fail once',({},info)=>{expect(n).toBe(1);expect(info.retry).toBe(1)})
    test('finish',({},info)=>{expect(n).toBe(1);expect(info.retry).toBe(1)})
})
test("other",({},info)=>expect(info.retry).toBe(0))
""")
    write("defer/other.spec.js","test('dependent',()=>{})")
    report=run("defer")
    assert [len(t["results"]) for t in report["tests"]]==[2,2,1,1,1],report
    assert [t["outcome"] for t in report["tests"]]==["expected","flaky","expected","expected","expected"],report
    print("Serial retry range and subsequent project passed.")

    write("rules/playwright.config.ts","""import {defineConfig} from '@playwright/test'
export default defineConfig({workers:1,retries:[{count:0},{count:2,condition:/network/i}],
    reporter:[['./observe.js',{outputFile:'live.txt'}],['blob']]})""")
    write("rules/observe.js","""export default class {
        onTestEnd(t,r){console.log(t.title,r.retry,t.retries)}
    }""")
    write("rules/cases.spec.ts","""import {test} from '@playwright/test'
test('recover',({},info)=>{if(info.retry<2)throw Error("Network is busy")})
test('permanent',()=>{throw Error("assertion")})
test('changed',({},info)=>{throw Error(info.retry?"assertion":"network")})
test.describe('local',()=>{
    test.describe.configure({retries:[{count:1},{count:3,condition:/other/}]})
    test('override',({},info)=>{if(!info.retry)throw Error("temporary")})
})""")
    result=run("rules",fail=True)
    assert [len(t["results"]) for t in result["tests"]]==[3,1,2,2],result
    path=root/"rules"
    events=(path/"live.txt").read_text().splitlines()
    assert events==["recover 0 2","recover 1 2","recover 2 2","permanent 0 0",
                   "changed 0 2","changed 1 0","override 0 1","override 1 1"],events
    write("rules/merge.ts","export default {reporter:[['./observe.js',{outputFile:'merged.txt'}]]}")
    merged=subprocess.run([exe,"merge-reports","-c","merge.ts","blob-report"],cwd=path,env=env,
                          capture_output=True,timeout=30)
    assert merged.returncode!=0 and json.loads(merged.stdout)["unexpected"]==2,merged
    assert (path/"merged.txt").read_text().splitlines()==events
    print("Conditional retry limits, changed errors, describe overrides and blob replay passed.")

    write("rerun/example.test.js", """import {test,expect} from 'cyberhand/test'
test.describe.serial('serial',()=>{
    let count=0
    test.describe.configure({retries:1})
    test('a',()=>expect(++count).toBe(1))
    test('b',({},info)=>expect(info.retry).toBe(1))
    test('c',()=>expect(count).toBe(1))
})
// A timed-out poll must leave setup state available to cleanup.
test.afterEach(async ({},info)=>{
    if(info.status==='timedOut')await info.attach('cleanup',{body:info.status})
})
test('timeout', async ()=>test.step('deadline',async()=>await expect.poll(()=>false,{timeout:5000}).toBe(true),{timeout:70}))
test('soft',()=>expect.soft(1).toBe(0))
test('next',({},info)=>expect(info.retry).toBe(0))
test.fail('known',()=>expect(1).toBe(0))
""")
    r = run("rerun", fail=True)
    assert [t["outcome"] for t in r["tests"]] == ["expected", "flaky", "expected", "unexpected", "unexpected", "expected", "expected"], r
    a, b, c, timeout = [test["results"] for test in r["tests"][:4]]
    assert len(a) == len(b) == 2 and len(c) == 1
    assert a[1]["workerIndex"] == b[1]["workerIndex"] != a[0]["workerIndex"]
    assert a[0]["parallelIndex"] == b[1]["parallelIndex"]
    assert timeout[0]["status"] == "timedOut", timeout
    assert any(s["title"]=="deadline" and s["status"]=="timedOut" for s in timeout[0]["steps"]), timeout
    assert any(a["name"]=="cleanup" for a in timeout[0]["attachments"]), timeout
    assert run("rerun", "--last-failed", fail=True)["total"] == 2
    assert run("rerun", "-g", "serial", "--fail-on-flaky-tests", fail=True)["flaky"] == 1
    assert run("rerun", "-x", fail=True)["unexpected"] == 1
    r = run("rerun", "--global-timeout=50", "-g", "timeout", fail=True)
    assert r["timedOut"], r
    print("Serial retry boundaries, worker replacement, last failures and hard timeouts passed.")

    write("filters/a.spec.js", """test.only('picked',()=>{})
test('ignored',()=>{throw Error('must not run')})""")
    assert run("filters")["expected"] == 1
    assert "forbidden" in run("filters", "--forbid-only", fail=True)["error"]
    write("filters/a.spec.js", """for(let i=0;i<7;++i)test('test '+i,()=>{})""")
    parts = [run("filters", "--fully-parallel", "--repeat-each=2", "--shuffle=73",
                 f"--shard={i}/3", "--list") for i in range(1, 4)]
    ids = [t["testId"] for p in parts for t in p["tests"]]
    assert len(ids) == len(set(ids)) == 14
    write("filters/list", "a.spec.js:123:55 > test 3\n")
    assert run("filters", "--test-list=list")["total"] == 1
    assert run("filters", "--test-list-invert=list")["total"] == 6
    write("filters/a.spec.js", """test('escape',({},info)=>info.outputPath('..','bad'))
test('attachment',async({},info)=>await info.attach('x',{path:'../other'}))
test('outer',()=>expect('x').toMatchSnapshot('../bad.txt'))""")
    assert run("filters", fail=True)["unexpected"] == 3
    assert not (root / "bad.txt").exists()
    write("filters/a.spec.js", """import {readFileSync} from 'node:fs'
test('invalid',()=>{})""")
    assert "unsupported test module" in run("filters", "--list", fail=True)["error"]
    write("filters/a.spec.js", """await request.newContext()
test('invalid',()=>{})""")
    assert "external operations" in run("filters", "--list", fail=True)["error"]
    print("Focus, sharding, repeat, list filters, workspace and collection restrictions passed.")

    write("snapshots/values.spec.js", """import {test,expect} from 'cyberhand/test'
test('one',()=>expect('abc').toMatchSnapshot())
test('two',()=>expect('def').toMatchSnapshot())
test('suffix',({},info)=>{
    info.snapshotSuffix='wide'
    expect(info.snapshotPath('label.aria.yml',{kind:'aria'})).toMatch(/label-wide[.]aria[.]yml$/)
    expect('f').toMatchSnapshot('label.txt')
})""")
    assert run("snapshots","--ignore-snapshots")["expected"] == 3
    folder = root / "snapshots/values.spec.js-snapshots"
    assert not folder.exists()
    assert run("snapshots",fail=True)["unexpected"] == 3
    assert {x.name: x.read_bytes() for x in folder.iterdir()} == {
        "one-1.txt": b"abc", "two-1.txt": b"def", "label-wide.txt": b"f"}
    assert run("snapshots")["expected"] == 3
    if os.name != "nt":
        (root / "snapshots/linked").symlink_to(root, target_is_directory=True)
        run("snapshots", "--output=linked", fail=True)
        assert not (root / ".last-run.json").exists()
    print("Test-specific baselines, compound extensions and output boundaries passed.")

    write("templates/playwright.config.json", json.dumps({
        "testDir": "spec", "snapshotDir": "saved", "projects": [{"name": "wide screen"}],
        "snapshotPathTemplate": "{snapshotDir}{/projectName}/{testFilePath}/{arg}{-snapshotSuffix}{ext}",
        "expect": {"toHaveScreenshot": {"pathTemplate": "{testDir}/shots/{testName}/{testFileBaseName}-{arg}{ext}"},
                   "toMatchAriaSnapshot": {"pathTemplate": "trees/{testFileDir}/{arg}{ext}"}}}))
    write("templates/spec/group/a.spec.js", r"""test('named case',({},info)=>{
    const short=path=>path.replaceAll('\\','/')
    expect(short(info.snapshotPath())).toMatch(/saved\/wide-screen\/group\/a.spec.js\/named-case-1.txt$/)
    expect('ok').toMatchSnapshot()
    expect(short(info.snapshotPath({kind:'screenshot'}))).toMatch(/spec\/shots\/named-case\/a.spec-named-case-2.png$/)
    expect(short(info.snapshotPath('tree.aria.yml',{kind:'aria'}))).toMatch(/trees\/group\/tree.aria.yml$/)
    info.snapshotSuffix='night'
    expect('label').toMatchSnapshot(['forms','label.txt'])
})""")
    assert run("templates", "-u")["expected"] == 1
    saved = root / "templates/saved/wide-screen/group/a.spec.js"
    assert (saved / "named-case-1.txt").read_text() == "ok"
    assert (saved / "forms/label-night.txt").read_text() == "label"
    print("Project and matcher templates and anonymous snapshot previews passed.")

    write("updates/values.spec.js", """test('values',()=>{
    expect('new').toMatchSnapshot('value.txt')
    expect('').toMatchSnapshot('empty.txt')
})""")
    baseline = root / "updates/values.spec.js-snapshots/value.txt"
    assert run("updates", "-u=none", fail=True)["unexpected"] == 1 and not baseline.exists()
    r = run("updates", "--retries=1", fail=True)
    assert r["unexpected"] == 1 and baseline.read_text() == "new", r
    assert len(r["tests"][0]["results"]) == 1 and baseline.with_name("empty.txt").read_bytes() == b""
    baseline.write_text("old")
    assert run("updates", "--update-snapshots=missing", fail=True)["unexpected"] == 1
    assert baseline.read_text() == "old"
    r = run("updates", "-u")
    assert baseline.read_text() == "new" and not r["tests"][0]["results"][0]["snapshots"][0]["created"], r
    write("updates/playwright.config.json", '{"updateSnapshots":"all"}')
    write("updates/values.spec.js", "test('text',()=>expect('third').toMatchSnapshot('value.txt'))")
    assert run("updates")["expected"] == 1 and baseline.read_text() == "third"
    write("updates/values.spec.js", "test('not',()=>expect('four').not.toMatchSnapshot('value.txt'))")
    assert run("updates")["expected"] == 1 and baseline.read_text() == "third"
    write("updates/values.spec.js", "test('added',()=>expect('five').toMatchSnapshot('fresh.txt'))")
    assert run("updates", "-u", "missing")["expected"] == 1 and baseline.with_name("fresh.txt").read_text() == "five"
    print("Snapshot update policies, empty baselines, review failures and negation passed.")

    write("api/cyberhand.config.jsonc", """{
        // These projects share no request cookies.
        "use":{"baseURL":""" + json.dumps(origin) + ""","extraHTTPHeaders":{"X-Project":"test"}},
        "projects":[{"name":"setup","testMatch":"*.setup.js","teardown":"cleanup"},
                    {"name":"main","testMatch":"*.spec.js","dependencies":["setup"]},
                    {"name":"cleanup","testMatch":"*.teardown.js"}],
    }""")
    write("api/data.setup.js", "test('initialize',()=>{})")
    write("api/data.teardown.js", "test('finish',()=>{})")
    write("api/http.spec.js", """for(const path of ['/one','/two'])test('read '+path,async({request})=>{
        const response=await request.get(path)
        expect(await response.json()).toEqual({path,cookie:null,header:'test'})
        expect((await request.cookies())[0].name).toBe('visited')
    })""")
    r = run("api", "--project=main")
    assert r["expected"] == 4, r
    slots = [t["results"][0]["workerIndex"] for t in r["tests"]]
    assert slots == [0, 1, 1, 2], slots
    assert run("api", "--project=main", "--no-deps")["expected"] == 2
    write("api/data.setup.js", "test('initialize',()=>{throw Error('setup failure')})")
    r = run("api", "--project=main", fail=True)
    assert (r["unexpected"], r["skipped"], r["expected"]) == (1, 2, 1), r
    print("HTTP-only fixtures, project dependencies, teardown on failure and JSONC passed.")

    # Existing services are externally owned. Listing and blocked
    # startup must leave them alone, including across project selection.
    server.events = []
    env["CH_TEST_VISIBLE"]="yes"
    env["CH_TEST_PRIVATE"]="hidden"
    write("services/playwright.config.json",json.dumps({
        "webServer":{"command":"exit 7","url":origin+"/health","reuseExistingServer":True},
        "globalSetup":"./globals.ts",
        "projects":[
            {"name":"live","webServer":{"command":"exit 8","port":server.server_port,
                                        "reuseExistingServer":True}},
            {"name":"conflict","default":False,"webServer":{"command":"exit 9","port":server.server_port}},
            {"name":"start","default":False,"webServer":{"command":"exit 10","wait":{"stdout":"ready"}}}
        ]
    }))
    write("services/globals.ts","""
        export default config=>{
            if(config.projects[0].webServer.length!==1)throw Error("project server missing")
            process.env.PREPARED="ready"
        }
    """)
    write("services/live.spec.ts","""
        test("web",async ({request,baseURL})=>{
            expect(baseURL).toBe("http://localhost:"""+str(server.server_port)+"""")
            expect(process.env.CH_TEST_VISIBLE).toBe("yes")
            expect(process.env.CH_TEST_PRIVATE).toBeUndefined()
            expect(process.env.PREPARED).toBe("ready")
            expect((await (await request.get("/test")).json()).path).toBe("/test")
        })
    """)
    assert run("services","--list")["total"]==1 and not server.events
    r=run("services","--test-env=CH_TEST_VISIBLE")
    assert r["expected"]==1 and server.events==["/health","/test"],(r,server.events)
    assert "already in use" in run("services","--project=conflict",fail=True)["errors"][0]["message"]
    assert "--allow-web-server" in run("services","--project=start",fail=True)["errors"][0]["message"]
    r=run("services","--project=start","--allow-web-server",fail=True)
    assert "exited before readiness" in r["errors"][0]["message"]
    print("Server reuse, base URL, scoped environment, opt-in and early exit passed.")

    server.events = []
    write("hooks/playwright.config.json", json.dumps({
        "globalSetup": ["./a", "./b"], "globalTeardown": ["./finish.js", "./close.js"],
        "globalTimeout": 15000, "use": {"baseURL": origin}}))
    write("hooks/common.ts", """import {request} from 'playwright'
export function hook(name:string) {
    return async config=>{
        const api=await request.newContext({baseURL:config.projects[0].use.baseURL})
        await api.get('/'+name)
        return async()=>{
            const result=await api.get('/cleanup-'+name)
            expect((await result.json()).cookie).toBe('visited=yes')
            await api.dispose()
        }
    }
}""")
    for name in ["a", "b", "finish", "close"]:
        write(f"hooks/{name}.ts", f"import {{hook}} from './common'; export default hook('{name}')")
    write("hooks/suite.spec.js", "test('run',async({request})=>await request.get('/test'))")
    assert run("hooks", "--list")["total"] == 1 and server.events == []
    r = run("hooks")
    assert r["expected"] == 1 and server.events == [
        "/a", "/b", "/test", "/cleanup-b", "/cleanup-a", "/finish", "/close"], (r, server.events)
    server.events.clear()
    write("hooks/b.ts", "export default ()=>{throw Error('setup failed')}")
    write("hooks/finish.ts", "export default ()=>{throw Error('cleanup failed')}")
    r = run("hooks", "--reporter=junit", fail=True)
    assert r["skipped"] == 1 and server.events == ["/a", "/cleanup-a", "/close"], (r, server.events)
    assert [e["stage"] for e in r["errors"]] == ["globalSetup", "globalTeardown"], r
    assert len(ElementTree.parse(r["reports"]["junit"]).findall(".//error")) == 2
    print("Global hooks, retained closures, teardown ordering and failure reports passed.")

    if os.environ.get("CH_TEST_ELECTRON"):
        # The runtime under test is the app itself. Its controller gets
        # no Node executable, Playwright, helper driver or default profile.
        write("app/main.cjs", """const {app, BrowserWindow}=require('electron')
const windows=[]
app.whenReady().then(()=>{
    const first=new BrowserWindow({show:false,width:540,height:380})
    windows.push(first)
    first.loadURL("data:text/html,<button onclick='this.textContent=42'>Go</button>")
})
app.on("window-all-closed",()=>app.quit())
setTimeout(()=>app.quit(),30000).unref()
""")
        launch = {"executablePath":os.environ["CH_TEST_ELECTRON"],
                  "args":["main.cjs"],"cwd":str(root/"app"),"env":{"CH_APP_PARAM":"test"}}
        write("settings/browser.json", json.dumps({"presets":{
             "app":{"electron":dict(launch,allowMainProcess=True)}, "pages":{"electron":launch}}}))
        write("app/application.spec.ts", """import {test, expect, _electron} from '@playwright/test'
test("isolated app and renderer", async()=>{
    let denied=false
    try{await _electron.launch({preset:"app",args:["another.js"]})}
    catch(e){denied=e.message.includes("preset")}
    expect(denied).toBe(true)
    const app=await _electron.launch({preset:"app"})
    try{
        const first=await app.firstWindow()
        expect(first.context()===app.context()).toBe(true)
        const button=first.getByRole("button")
        await button.click()
        await expect(button).toHaveText("42")
        const window=await app.browserWindow(first)
        expect(await app.evaluate(({app},win)=>[process.pid,process.env.CH_APP_PARAM,
            app.getPath('userData').includes('cyberhand-browser-'),win.isVisible()],window))
            .toEqual([app.process().pid,"test",true,false])
        await window.dispose()
        const record=await app.evaluateHandle(()=>({name:"proof"}))
        expect(await (await record.getProperty("name")).jsonValue()).toBe("proof")
        await record.dispose()
        const waiting=app.waitForEvent("window",{timeout:8000})
        let value
        app.on("console",async message=>{
            if(message.type()==="log")value=await message.args()[0].jsonValue()
        })
        await app.evaluate(async({BrowserWindow})=>{
            console.log({from:"main"})
            const other=new BrowserWindow({show:false})
            await other.loadURL("data:text/html,<title>Two</title>")
        })
        const second=await waiting
        expect(value).toEqual({from:"main"})
        expect(await second.title()).toBe("Two")
        expect(app.windows().length).toBe(2)
        await second.close()
    }finally{await app.close()}
    const limited=await _electron.launch({preset:"pages"})
    try{
        const first=await limited.firstWindow()
        let blocked=false
        try{await limited.evaluate(()=>42)}catch(e){blocked=e.message.includes("allowMainProcess")}
        expect(blocked).toBe(true)
        const closed=limited.waitForEvent("close",{timeout:8000})
        await first.close()
        expect(await closed===limited).toBe(true)
        expect(limited.windows().length).toBe(0)
    }finally{await limited.close()}
})
""")
        assert run("app")["expected"] == 1
        print("Electron preset, window, main process, console and natural exit passed.")

    presets = {}
    for name, suffix in [("chromium", "BROWSER"), ("firefox", "FIREFOX"), ("webkit", "WEBKIT")]:
        path = os.environ.get("CH_TEST_" + suffix)
        if path:
            presets[name] = {"browserName": name, "executable": path}
    if not presets:
        return
    write("settings/browser.json", json.dumps({"presets": presets}))

    # A local test peer proposes data. Generated callbacks operate through
    # the normal page API and still work after the peer goes away.
    class Generator(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            self.server.requests.append(self.rfile.read(int(self.headers["Content-Length"])))
            plan={"done":True,"steps":[{"by":"role","role":"button","name":"Go","action":"click"}]}
            answer=json.dumps({"choices":[{"finish_reason":"stop","message":{"content":json.dumps(plan)}}]}).encode()
            self.send_response(200)
            self.send_header("Content-Type","application/json")
            self.send_header("Content-Length",str(len(answer)))
            self.end_headers()
            self.wfile.write(answer)

    write("generate/playwright.config.json",json.dumps({"use":{"preset":next(iter(presets))}}))
    write("generate/generate.spec.ts","""import {test,expect} from '@playwright/test'
test('perform',async({page})=>{
    await page.setContent('<button onclick="this.textContent=42">Go</button>')
    await page.perform("Push Go")
    await expect(page.getByRole("button")).toHaveText("42")
})""")
    with ThreadingHTTPServer(("127.0.0.1",0),Generator) as generator:
        generator.requests=[]
        threading.Thread(target=generator.serve_forever,daemon=True).start()
        write("settings/models.json",json.dumps({"providers":{"local":{
            "base_url":f"http://127.0.0.1:{generator.server_port}/v1","models":[{"id":"main","input":["text"]}]}}}))
        args=["--run-agents=missing","--agent-model=local/main"]
        result=run("generate",*args,"--update-source-method=overwrite")
        assert result["sourceUpdates"]["files"]==["generate.spec.ts"]
        assert run("generate",*args)["expected"]==1 and len(generator.requests)==1
        generator.shutdown()
    assert run("generate")["expected"]==1
    print("Generated callbacks and offline page.perform replay passed.")

    write("gallery/playwright.config.json", json.dumps({
        "workers":3,"use":{"baseURL":origin+"/gallery"},
        "projects":[{"name":name,"use":{"browserName":name,"preset":name}} for name in presets]}))
    write("gallery/stories.spec.ts", """import {test,expect} from '@playwright/test'
test('component gallery',async({mount,page,baseURL})=>{
    let navigations=0
    await page.route('**/gallery',async route=>{
        navigations++
        await route.fulfill({contentType:'text/html',body:
            '<button>outside</button><div id="root"></div><script>'+
            'const root=document.querySelector("#root");let count=0;'+
            'window.mount=async({story,props})=>{'+
            'const title=props?.title??story;const button=document.createElement("button");'+
            'button.textContent=title+":"+count;button.onclick=async()=>{'+
            'button.textContent=await props.click(++count)};root.replaceChildren(button)};'+
            'window.unmount=async()=>{root.replaceChildren()}</script>'})
    })
    let clicks=0
    const first=await mount('Buttons/Test',{title:'one',click:n=>{clicks=n;return 'clicked'}})
    expect(page.url()).toBe(baseURL)
    const button=first.getByRole('button')
    await expect(button).toHaveText('one:0')
    await button.click()
    await expect(button).toHaveText('clicked')
    expect(clicks).toBe(1)
    await first.update({title:'two'})
    await expect(button).toHaveText('two:1')
    expect(navigations).toBe(1)
    await first.unmount()
    await expect(first).toBeEmpty()
    const next=await mount('Fresh')
    await expect(next).toHaveText('Fresh:0')
    expect(navigations).toBe(2)
})""")
    assert run("gallery")["expected"] == len(presets)
    print("Story fixtures, prop callbacks, updates, unmount and fresh navigation passed for",list(presets))

    write("diagnostics/playwright.config.json",json.dumps({
        "workers":3,"reporter":["blob","json"],
        "projects":[{"name":name,"use":{"browserName":name,"preset":name}} for name in presets]}))
    write("diagnostics/detail.ts", """export function conflict(){
    const cause = new Error('inner')
    const outer = new Error('outer',{cause})
    throw outer
}""")
    write("diagnostics/demo.spec.ts","""import {test,expect} from '@playwright/test'
import {conflict} from './detail'
test('immediate',async({page},info)=>{
    await page.setContent('<button>first value</button><input type=password value=omitted>')
    await expect.soft(page.getByRole('button')).toHaveText('absent',{timeout:120})
    expect(info.errors).toHaveLength(1)
    expect(info.error.errorContext).toContain('first value')
    await page.setContent('<button>replacement</button>')
    expect.soft(1,'second').toBe(2)
    expect(test.info().errors).toHaveLength(2)
    conflict()
})
""")
    result=run("diagnostics",fail=True)
    assert result["unexpected"]==len(presets),result
    for test in result["tests"]:
        row=test["results"][0]
        failures=row["errors"]
        assert len(failures)==3,failures
        assert failures[2]['message']=='outer',failures[2]
        assert "first value" in failures[0]["errorContext"] and "omitted" not in str(failures)
        assert "second" in failures[1]["message"]
        assert failures[2]["cause"]["message"]=="inner" and "cause" not in failures[2]["cause"]
        loc=failures[2]["location"]
        assert Path(loc["file"]).name=="detail.ts" and loc["line"]==3,loc
        context=next(item for item in row["attachments"] if item["name"]=="error-context")
        assert context["contentType"]=="text/markdown"
        text=Path(context["path"]).read_text(encoding="utf-8")
        assert "first value" in text and "replacement" not in text and "omitted" not in text,text
        assert "detail.ts:3" in text and "const outer" in text and "inner" in text,text
        assert "_pageSnapshot" not in row
    with ZipFile(result["reports"]["blob"]) as archive:
        assert any(b"# Error details" in archive.read(name) for name in archive.namelist()
                   if name.startswith("resources/"))
    print("Immediate soft errors, receiver snapshots and mapped error causes passed for",list(presets))
    write("context/playwright.config.json",json.dumps({"use":{"preset":next(iter(presets))}}))
    write("context/manual.spec.ts","""test('failed',async({page})=>{
    await page.setContent('<h1>content for diagnostics</h1>')
    throw Error('a failure')
})""")
    other=run("context",fail=True)["tests"][0]["results"][0]
    assert "content for diagnostics" in Path(other["attachments"][0]["path"]).read_text(encoding="utf-8")
    print("Failure attachments, scoped source excerpts and page fallback passed.")

    if "chromium" in presets:
        def browser(*args):
            result=subprocess.run([exe,"browser","-s","fixturehost",*args],cwd=root,env=env,
                                  capture_output=True,timeout=30)
            assert not result.returncode,(result.stdout,result.stderr)
            return json.loads(result.stdout)["result"]
        endpoint=browser("launch-server","--preset=chromium")["endpoint"]
        try:
            # The endpoint is granted by the host, never by a project
            # file. A mismatching endpoint must not silently run locally.
            write("settings/browser.json",json.dumps({"presets":{**presets,"peer":{
                "browserName":"chromium","wsEndpoint":endpoint}}}))
            settings={"workers":1,"use":{"preset":"peer","connectOptions":{"wsEndpoint":endpoint},
                "reuseContext":True,"viewport":{"width":640,"height":360},
                "contextOptions":{"baseURL":origin,"locale":"de-DE","viewport":{"width":400,"height":260},
                                  "extraHTTPHeaders":{"X-Project":"context"}}}}
            write("connected/playwright.config.js","export default "+json.dumps(settings))
            write("connected/peer.spec.js","""import {test,expect} from '@playwright/test'
let previous,worker
test("remote",async({browser,context,page,locale,viewport,reuseContext,request})=>{
    expect((await browser.info()).transport).toBe('playwright')
    expect(reuseContext).toBe(true)
    worker=browser
    previous=page
    expect(locale).toBe("de-DE")
    expect(viewport.width).toBe(640)
    await page.goto("/connected")
    expect(await page.evaluate(()=>[innerWidth,navigator.language])).toEqual([640,"de-DE"])
    await page.evaluate(()=>localStorage.setItem("old","yes"))
    expect((await (await request.get("/headers")).json()).header).toBe("context")
})
test("clean checkout",async({browser,context,page})=>{
    expect(browser).toBe(worker)
    expect(previous.isClosed()).toBe(true)
    expect((await browser.info()).reusableContext).toBe(context.name)
    expect(context.pages()).toHaveLength(1)
    expect(page.url()).toBe("about:blank")
    expect(await context.cookies()).toHaveLength(0)
    await page.goto("/fresh")
    expect(await page.evaluate(()=>localStorage.getItem("old"))).toBe(null)
})""")
            report=run("connected")
            assert report["expected"]==2,report
            settings["use"]["connectOptions"]["wsEndpoint"]="ws://127.0.0.1:1/wrong"
            write("connected/playwright.config.js","export default "+json.dumps(settings))
            refused=run("connected","--grep=remote",fail=True)
            assert "must match" in json.dumps(refused),refused
        finally:
            browser("server-close")
        print("Test worker endpoint grant, context settings, reuse and storage isolation passed.")
        write("options/playwright.config.js","export default "+json.dumps({"use":{
            "preset":"chromium","contextOptions":{"baseURL":origin,"recordHar":{"path":"capture.har"}},
            "launchOptions":{"headless":True},"reuseContext":True}}))
        write("options/record.spec.js","""import {test,expect} from '@playwright/test'
test('context-only option',async({page,headless,baseURL,serviceWorkers})=>{
    expect(headless).toBe(true)
    expect(serviceWorkers).toBe('allow')
    await page.goto('/recorded')
    expect(page.url()).toBe(baseURL+'/recorded')
})""")
        assert run("options")["expected"]==1
        entries=json.loads((root/"options/capture.har").read_bytes())["log"]["entries"]
        assert any(e["request"]["url"]==origin+"/recorded" for e in entries),entries
        print("Nested context options and per-test HAR output passed.")

        # A manually created page or request client should see the
        # current test's options even if no page fixture is requested.
        write("manual/playwright.config.js","export default "+json.dumps({"workers":1,"use":{
            "preset":"chromium","contextOptions":{"baseURL":origin,"viewport":{"width":650,"height":300}},
            "extraHTTPHeaders":{"X-Project":"outer"},"testIdAttribute":"tid"}}))
        write("manual/defaults.spec.js","""import {test,expect} from '@playwright/test'
// The first runnable test supplies the pool used by beforeAll.
test.beforeAll(async({browser})=>{
    const p=await browser.newPage()
    try{await p.goto('/setup');expect(await p.evaluate(()=>innerWidth)).toBe(702)}
    finally{await p.close()}
})
test.describe('overrides',()=>{
    test.use({viewport:{width:702,height:320},extraHTTPHeaders:{'X-Project':'inner'}})
    test('active',async({browser,playwright})=>{
        const ctx=await browser.newContext()
        const request=await playwright.request.newContext()
        try{
            const p=await ctx.newPage()
            await p.goto('/inner')
            expect(await p.evaluate(()=>innerWidth)).toBe(702)
            await p.setContent('<button tid="ok">OK</button>')
            await expect(p.getByTestId('ok')).toHaveCount(1)
            expect((await (await request.get('/api')).json()).header).toBe('inner')
        }finally{await ctx.close();await request.dispose()}
    })
})
test('restored',async({browser,playwright})=>{
    const p=await browser.newPage({viewport:{width:551,height:320}})
    const request=await playwright.request.newContext()
    try{
        await p.goto('/outer')
        expect(await p.evaluate(()=>innerWidth)).toBe(551)
        expect((await (await request.get('/api')).json()).header).toBe('outer')
    }finally{await p.close();await request.dispose()}
})""")
        assert run("manual")["expected"]==2
        print("Manual context, page and request defaults, overrides and restoration passed.")

    write("chunks/playwright.config.js", "export default " + json.dumps({
        "workers": 3, "projects": [{"name": key, "use": {"browserName": key, "preset": key}}
                                   for key in presets]}))
    write("chunks/delta.spec.ts", """import {test,expect} from '@playwright/test'
test('per-document deltas', async ({context,page,browserName},info) => {
    const instrument = n => {
        window.__coverage__={'app.js':{path:'app.js',s:{0:n,1:0},f:{},b:{},
            statementMap:{0:{start:{line:1}},1:{start:{line:2}}},fnMap:{},branchMap:{}}}
    }
    await page.evaluate(instrument,10)
    await context.tracing.start({_coverage:true})
    await page.evaluate(()=>window.__coverage__['app.js'].s[0]+=3)
    await page.evaluate(()=>window.__coverage__['app.js'].s[0]+=4)
    const other=await context.newPage()
    await other.evaluate(instrument,5)
    await other.close()
    await context.tracing.stopChunk({path:info.outputPath(browserName+'-1.zip')})
    await page.evaluate(()=>window.__coverage__['app.js'].s[0]+=100)
    await context.tracing.startChunk()
    await page.evaluate(()=>window.__coverage__['app.js'].s[0]++)
    await context.tracing.stop({path:info.outputPath(browserName+'-2.zip')})
    expect(await page.evaluate(()=>window.__coverage__['app.js'].s[0])).toBe(118)
})""")
    run("chunks")
    for engine in presets:
        for part, hits in [(1, 12), (2, 1)]:
            with ZipFile(next((root / "chunks").rglob(f"{engine}-{part}.zip"))) as chunk:
                assert json.loads(chunk.read("trace.coverage"))["app.js"]["s"] == {"0": hits, "1": 0}
    print("Istanbul chunk boundaries and closed page counters passed for", list(presets))

    write("coverage/playwright.config.ts", "export default " + json.dumps({
        "workers": 3, "reporter": [["coverage", {"outputDir": "metrics"}], ["blob"]],
        "use": {"trace": {"mode": "on", "coverage": True, "snapshots": False, "screenshots": False}},
        "projects": [{"name": key, "use": {"browserName": key, "preset": key}} for key in presets]}))
    write("coverage/counters.spec.ts", """import {test, expect} from '@playwright/test'
const inject = value => {
    const file='src/<widget>.js'
    window.__coverage__={[file]:{path:file, s:{0:value,1:0,2:1}, f:{0:1}, b:{0:[1,0]},
        statementMap:{0:{start:{line:4}},1:{start:{line:8}},2:{start:{line:4}}},
        fnMap:{0:{name:'render',decl:{start:{line:4}}}},branchMap:{0:{locations:[{start:{line:5}},{}],line:6}}}}
}
test('manual and fixture contexts',async ({browser,page}) => {
    await page.evaluate(inject,3)
    const other=await browser.newContext()
    await (await other.newPage()).evaluate(inject,7)
    await other.close()
})
test.describe('conditional',()=>{
    test.use({trace:{mode:'retain-on-failure',_coverage:true,screenshots:false,snapshots:false}})
    test('early close',async({browser})=>{
        const page=await browser.newPage()
        await page.evaluate(inject,4)
        await page.close()
        expect(1).toBe(2)
    })
    test('discard',async({browser})=>{
        const page=await browser.newPage()
        await page.evaluate(inject,100)
        await page.close()
    })
})""")
    report=run("coverage",fail=True)
    count=len(presets)
    assert (report['expected'],report['unexpected'])==(count*2,count), report
    assert report['coverage']['statements']=={"covered":2,"total":3,"percent":66.67}, report
    total=14*count
    metrics=Path(report["coverage"]["json"])
    data=json.loads(metrics.read_bytes())["src/<widget>.js"]
    assert data["s"]=={"0":total,"1":0,"2":3*count}, data
    assert data["b"]["0"]==[3*count,0] and data["f"]["0"]==3*count
    lcov=Path(report["coverage"]["lcov"]).read_text()
    assert f"DA:4,{total}\nDA:8,0" in lcov and "BRDA:6,0,1,0" in lcov and f"FNDA:{3*count},render" in lcov
    html=Path(report["reports"]["coverage"]).read_text(encoding="utf-8")
    assert "&lt;widget&gt;" in html and "<widget>" not in html
    merged=subprocess.run([exe,"merge-reports","--reporter=coverage","blob-report"],cwd=root/"coverage",
                          env=env,capture_output=True,timeout=30)
    assert merged.returncode!=0 and json.loads(merged.stdout)["unexpected"]==count,merged
    assert metrics.read_bytes()==(root/"coverage/coverage/coverage-final.json").read_bytes()
    print("Istanbul, LCOV, HTML, early context close, trace retention and offline merge passed for",list(presets))

    write("pages/playwright.config.js", """import {defineConfig} from '@playwright/test'
export default defineConfig({
    workers:3,
    use:{baseURL:""" + json.dumps(origin) + """,trace:'on',screenshot:'on',video:{mode:'on',size:{width:320,height:240}}},
    projects:""" + json.dumps(list(presets)) + """.map(name=>({name,use:{
        browserName:name,preset:name,viewport:{width:600,height:400},testIdAttribute:'tid'
    }}))
})""")
    write("pages/example.spec.js", """import {test,expect} from 'playwright/test'
let last
test('page',async({browser,context,page,browserName},info)=>{
    expect(browser.browserType().name()).toBe(browserName)
    last=browser.id()
    expect(page.context()).toBe(context)
    await page.goto('/first')
    await page.setContent('<button tid="a">Go</button>')
    await expect(page.getByTestId('a')).toHaveText('Go')
    expect(await page.evaluate(()=>innerWidth)).toBe(600)
    const path=info.outputPath('nested','sample.png')
    await page.screenshot({path})
    await info.attach('sample',{path})
    expect((await context.cookies()).length).toBeGreaterThan(0)
})
test('fresh',async({browser,context,page})=>{
    expect(browser.id()).toBe(last)
    expect(await context.cookies()).toHaveLength(0)
    expect(page.url()).toBe('about:blank')
    await page.setContent('<input checked type=checkbox><input type=password value=omitted><textarea>old</textarea><div></div><iframe srcdoc="Left"></iframe><iframe srcdoc="Right"></iframe>')
    await page.evaluate(()=>{
        document.querySelector('input').checked=false
        document.querySelector('textarea').value='Edited'
        document.querySelector('div').attachShadow({mode:'open'}).innerHTML='<b>Nested</b>'
    })
})
""")
    r = run("pages", "--timeout=60000")
    assert r["expected"] == 2 * len(presets), r
    for test in r["tests"]:
        if test["title"] == "page":
            steps = test["results"][0]["steps"]
            assert any(s.get("category") == "expect" and "toHaveText" in s["title"] for s in steps)
            assert any(s.get("category") == "pw:api" and s.get("params") == {"url": "/first"} for s in steps)
            proof = next(s for s in steps if s.get("category") == "test.attach")
            assert proof["attachments"][0]["name"] == "sample"
        files = {row["name"]: Path(row["path"]) for row in test["results"][0]["attachments"]}
        assert files["screenshot"].read_bytes().startswith(b"\x89PNG")
        with ZipFile(files["trace"]) as archive:
            assert "trace.trace" in archive.namelist()
            if test["title"] == "page":
                # A saved trace remains usable after the test output directory is gone.
                events = map(json.loads, archive.read("test.trace").splitlines())
                sample = next(a for e in events for a in e.get("attachments", []) if a["name"] == "sample")
                assert "path" not in sample and archive.read(sample["file"]) == files["sample"].read_bytes()
            if test["title"] == "fresh":
                # Both children use about:srcdoc. Their owner references
                # must survive independently, even when URLs coincide.
                frames = [event["snapshot"] for event in map(json.loads, archive.read("trace.trace").splitlines())
                          if event["type"] == "frame-snapshot"]
                main = next(s for s in frames if s["isMainFrame"] and "Nested" in str(s["html"]))
                tree = str(main["html"])
                assert "Edited" in tree and "omitted" not in tree, tree
                assert "__playwright_shadow_root_" in tree and "__playwright_checked_': 'false'" in tree
                children = {s["frameId"] for s in frames if not s["isMainFrame"] and
                            (s["callId"], s["phase"]) == (main["callId"], main["phase"])}
                assert len(children) == 2 and all("/snapshot/" + child in tree for child in children)
        assert files["video"].read_bytes().startswith(b"\x1aE\xdf\xa3")
    print("Shared browser, isolated context, automatic trace, screenshot and video passed for", list(presets))
    if "chromium" in presets:
        # The worker owns the page, even between actions. Explicitly
        # request a headless fixture so this also runs without a desktop.
        write("debug/example.spec.ts", """
            import { test } from '@playwright/test'
            test.use({headless:true})
            test("control", async ({page}) => {
                await page.setContent("<h1>Ready</h1>")
                await page.pause()
            })
        """)
        debug = subprocess.Popen([exe, "test", "--debug", "cli", "--controller=probe",
                                  "--preset=chromium", "--global-timeout=20000"],
                                 cwd=root / "debug", env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            line = next((s for s in debug.stderr if b"ch browser attach tw-" in s), None)
            assert line, debug.stdout.read()
            session = line.split()[-1].decode()
            def inspect(*args, name="probe", fail=False):
                r = subprocess.run([exe, "browser", "--controller", name, "-s", session, *args],
                                   cwd=root / "debug", env=env, capture_output=True, timeout=5)
                assert (r.returncode != 0) == fail, r
                return json.loads(r.stdout)
            inspect("attach", session, name="other", fail=True)
            first = inspect("debug-status")["result"]
            assert first["action"] == "set-content" and first["line"] == 5, first
            inspect("step-over", "--pause-id=" + first["pauseId"])
            until = time.monotonic() + 5
            while True:
                second = inspect("debug-status")["result"]
                if second["paused"]:
                    break
                assert time.monotonic() < until, second
                time.sleep(.05)
            assert second["action"] == "pause" and second["line"] == 6, second
            inspect("resume", "--pause-id=" + first["pauseId"], fail=True)
            assert inspect("eval", "() => document.body.innerText")["result"] == "Ready"
            inspect("resume", "--pause-id=" + second["pauseId"])
            assert json.loads(debug.stdout.read())["expected"] == 1
            inspect("debug-status", fail=True)
        finally:
            debug.wait(timeout=25)
        assert run("debug", "--preset=chromium")["expected"] == 1
        print("Test debugger, scoped attachment, stepping, stale pause and headless pause passed.")

        write("images/playwright.config.json", json.dumps({
            "use": {"preset": "chromium", "viewport": {"width": 320, "height": 240}},
            "expect": {"timeout": 1000, "toHaveScreenshot": {"pathTemplate": "shots/{arg}{ext}"},
                       "toMatchAriaSnapshot": {"pathTemplate": "trees/{arg}{ext}"}}}))
        for name in ["Before", "After"]:
            write("images/shot.spec.js", """test('image',async({page})=>{
                await page.setContent('<button>""" + name + """</button>')
                await expect(page).toHaveScreenshot('frame.png')
                await expect(page.getByRole('button')).toMatchAriaSnapshot({name:'btn.aria.yml'})
            })""")
            r = run("images", "-u")
            assert len(r["tests"][0]["results"][0]["snapshots"]) == 2, r
            assert name in (root / "images/trees/btn.aria.yml").read_text()
            assert (root / "images/shots/frame.png").read_bytes().startswith(b"\x89PNG")
        assert run("images", "--update-snapshots=none")["expected"] == 1
        print("Stable screenshot and ARIA baseline updates passed.")
        write("inline/playwright.config.json", json.dumps({
            "use": {"preset": "chromium"}, "expect": {"timeout": 500}}))
        write("inline/helpers.js", """export async function tree(page) {
    await expect(page.getByRole('button')).toMatchAriaSnapshot('')
}""")
        write("inline/spec file.spec.ts", """import { tree } from './helpers.js'
test('inline',async({page})=>{
    await page.setContent('<button>Test ` ${unknown}</button>')
    await tree(page)
    await expect(page.getByRole('button')).toMatchAriaSnapshot(``)
})""")
        entry = root / "inline/spec file.spec.ts"
        helper = root / "inline/helpers.js"
        original = entry.read_bytes()
        r = run("inline", "-u")
        patch = Path(r["sourceUpdates"]["patch"])
        assert entry.read_bytes() == original and "helpers.js" in patch.read_text(), r
        if shutil.which("git"):
            subprocess.run(["git", "apply", "--check", str(patch)], check=True, cwd=entry.parent)
        r = run("inline", "--update-source-method=overwrite", "-u")
        assert len(r["sourceUpdates"]["files"]) == 2
        assert r"\${unknown}" in helper.read_text() and r"\`" in entry.read_text()
        assert run("inline")["expected"] == 1
        write("inline/helpers.js", helper.read_text().replace("Test", "Outdated"))
        run("inline", "--update-source-method=3way", "-u", "all")
        assert "<<<<<<< current" in helper.read_text() and ">>>>>>>" in helper.read_text()
        print("Inline ARIA patches, escaped templates, overwrite and conflict markers passed.")




if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Server) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            with tempfile.TemporaryDirectory() as folder:
                check(Path(sys.argv[1]).resolve(), Path(folder), server)
        finally:
            server.shutdown()
