"""Run the standalone CLI against a local origin and a disposable browser.

Supply the executable as argv[1] and CH_TEST_BROWSER as the browser path.
No other profile, service, network origin or model endpoint is needed.
"""
import base64
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Page(BaseHTTPRequestHandler):
    visits = []
    posts = []

    def echo_socket(self):
        # A local RFC 6455 peer for short text and binary frames. No
        # third-party server, remote connection or browser plugin.
        key = self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        self.protocol_version = "HTTP/1.1"
        self.send_response(101)
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        self.send_header("Sec-WebSocket-Accept", base64.b64encode(hashlib.sha1(key.encode()).digest()).decode())
        if "Sec-WebSocket-Protocol" in self.headers:
            self.send_header("Sec-WebSocket-Protocol", self.headers["Sec-WebSocket-Protocol"].split(",")[0])
        self.end_headers()
        self.close_connection = True
        try:
            while True:
                header = self.rfile.read(2)
                if len(header) != 2:
                    return
                opcode, length = header[0] & 15, header[1] & 127
                assert length < 126 and header[1] & 128
                mask = self.rfile.read(4)
                data = bytes(b ^ mask[i % 4] for i, b in enumerate(self.rfile.read(length)))
                self.wfile.write(bytes([128 | opcode, length]) + data)
                if opcode == 8:
                    return
        except ConnectionError:
            return

    def do_POST(self):
        Page.posts.append(self.path)
        body = self.rfile.read(int(self.headers["Content-Length"]))
        self.send_response(201)
        self.send_header("Content-Type", "application/json")
        self.send_header("X-Reply", "accepted")
        self.end_headers()
        self.wfile.write(body)

    do_PUT = do_POST

    def do_GET(self):
        Page.visits.append(self.path)
        if self.path=="/scope.js":
            self.send_response(200)
            self.send_header("Content-Type","application/javascript")
            self.end_headers()
            self.wfile.write(b"self.addEventListener('activate',e=>e.waitUntil(self.clients.claim()))")
            return
        if self.path=="/movie" and hasattr(self.server,"movie"):
            body=self.server.movie.read_bytes()
            self.send_response(200)
            self.send_header("Content-Type","video/"+self.server.movie.suffix[1:])
            self.send_header("Content-Length",str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if (self.path=="/viewer/index.html" or re.fullmatch(r"/viewer/resources/[a-f0-9]{64}\.jpg",self.path)) and hasattr(self.server,"viewer"):
            body=(self.server.viewer / self.path.removeprefix("/viewer/")).read_bytes()
            self.send_response(200)
            self.send_header("Content-Type","image/jpeg" if self.path.endswith(".jpg") else "text/html")
            self.send_header("Content-Length",str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path.startswith("/echo") and self.headers.get("Upgrade", "").lower() == "websocket":
            self.echo_socket()
            return
        if self.path == "/storage-worker.js":
            # If a private storage navigation reaches a Service Worker,
            # this independent fetch makes that visible at the server.
            self.send_response(200)
            self.send_header("Content-Type","application/javascript")
            self.end_headers()
            self.wfile.write(b"""self.addEventListener("install",e=>e.waitUntil(self.skipWaiting()))
                self.addEventListener("activate",e=>e.waitUntil(self.clients.claim()))
                self.addEventListener("fetch",e=>{
                    if(new URL(e.request.url).pathname==="/")e.respondWith(fetch("/unexpected-storage-fetch"))
                })""")
            return
        if self.path == "/protected":
            # Never include an incoming Authorization field in the response.
            local = self.headers["Host"].startswith("127.0.0.1:")
            expected = b"local:one" if local else b"other:two"
            if self.headers.get("Authorization") != "Basic " + base64.b64encode(expected).decode():
                self.send_response(401)
                self.send_header("WWW-Authenticate", 'Basic realm="fixture"')
                self.end_headers()
                return
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(b"<title>local</title>" if local else b"<title>other</title>")
            return
        if self.path.startswith("/wire-headers"):
            self.protocol_version="HTTP/1.1"
            self.close_connection=False
            self.wfile.write(b"HTTP/1.1 103 Early Hints\r\nX-Early: no\r\n\r\n")
            self.send_response(202,"Fixture accepted")
            self.send_header("X-FiElD","first:one")
            self.send_header("x-OTHER","separate")
            self.send_header("x-fIeld","last")
            self.send_header("Content-Type","application/json")
            body=json.dumps(list(self.headers.raw_items())).encode()
            self.send_header("Content-Length",str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path == "/api-keepalive":
            self.protocol_version = "HTTP/1.1"
            self.close_connection = False
            self.send_response(200)
            self.send_header("Content-Length","2")
            self.end_headers()
            self.wfile.write(b"ok")
            return
        if self.path == "/api-login":
            self.send_response(200)
            self.send_header("Set-Cookie","secret=one; HttpOnly; Path=/")
            self.send_header("Set-Cookie","other=two; Path=/")
            self.end_headers()
            self.wfile.write(b"ok")
            return
        if self.path == "/cross":
            self.send_response(302)
            self.send_header("Location",f"http://localhost:{self.server.server_port}/headers")
            self.end_headers()
            return
        if self.path in ("/compressed", "/brotli"):
            self.send_response(200)
            brotli = self.path == "/brotli"
            self.send_header("Content-Encoding", "br" if brotli else "gzip")
            self.end_headers()
            # A fixed encoding of "decoded" keeps the fixture independent
            # of an installed Brotli encoder.
            self.wfile.write(bytes.fromhex("0b03806465636f64656403") if brotli else gzip.compress(b"decoded"))
            return
        if self.path.startswith("/form-result?"):
            # Keep the old document alive past the input acknowledgement.
            time.sleep(.15)
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(b"<title>submitted</title>")
            return
        if self.path == "/idle-delay":
            # No headers for longer than the entire quiet interval.
            time.sleep(.8)
            self.send_response(204)
            self.end_headers()
            return
        if self.path == "/api-slow":
            time.sleep(.4)
            self.send_response(204)
            self.end_headers()
            return
        if self.path == "/invalid":
            self.send_error(404)
            return
        if self.path == "/cross-origin-hop":
            self.send_response(302)
            self.send_header("Location", f"http://localhost:{self.server.server_port}/redirect-denied")
            self.end_headers()
            return
        if self.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "/headers")
            self.end_headers()
            return
        if self.path in ("/bytes","/large-bytes"):
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.end_headers()
            self.wfile.write(bytes(range(256))*(4097 if self.path=="/large-bytes" else 1))
            return
        if self.path == "/stream":
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Disposition", "attachment; filename=stream.bin")
            self.send_header("Content-Length", str(2 << 20))
            self.end_headers()
            try:
                for _ in range(128):
                    self.wfile.write(bytes(16384))
                    time.sleep(.08)
            except ConnectionError:
                pass
            return
        if self.path == "/headers":
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps(dict(self.headers)).encode())
            return
        data = b"""<!doctype html><title>Local only</title>
            <script>window.first=[innerWidth,localStorage.getItem('token')]
                    window.early=window.seed||null</script>
            <input aria-label="Message"><button>Submit</button>"""
        if self.path == "/idle-parent":
            data += b'<iframe src="/idle-child"></iframe>'
        if self.path == "/idle-child":
            data += b"<script>fetch('/idle-delay').then(()=>parent.done=parent.performance.now())</script>"
        if self.path == "/recorder":
            data += f"""<input type=password id=secret><input type=checkbox id=box>
                <select id=choice><option>A</option><option>B</option></select>
                <iframe name=other src="http://localhost:{self.server.server_port}/child"></iframe>
                <script>window.count=0;document.querySelector('button').onclick=()=>window.count++</script>""".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        if self.path == "/script-policy":
            self.send_header("Content-Security-Policy", "script-src 'none'")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


def check_auto_names(cli, root):
    """Leave a context and a browser alive across two interpreter runs."""
    settings = {"presets":{"local":{"executable":os.environ["CH_TEST_BROWSER"],"isolated":True}}}
    (root/"home").mkdir(exist_ok=True)
    (root/"home"/"browser.jsonc").write_text(json.dumps(settings),encoding="utf-8")
    script = """async page=>{
        const ctx=await browser.newContext()
        const other=await chromium.launch({preset:"local"})
        return [ctx.name,other.name,other.id()]
    }"""
    first, second = [cli("run-code",script)["result"] for _ in range(2)]
    assert all(a != b for a,b in zip(first,second)), (first,second)
    # An explicit name remains exclusive even if an earlier script failed.
    cli("run-code",'async page=>{await browser.newContext({name:"hold"});throw Error("stop")}',fail=True)
    duplicate = cli("run-code",'async page=>await browser.newContext({name:"hold"})',fail=True)
    assert "provide a new context name" in duplicate["error"], duplicate
    cli("context-close","hold")
    for context,session,identity in (first,second):
        cli("context-close",context)
        cli("-s",session,"close","--browser-id="+identity)
    print("Fresh context and browser names across runs and explicit collision rejection passed.")


def check_browser_root(cli, root, tab):
    """The invoking host alone authorizes browser input and output files."""
    scope=root/"browser-files"
    scope.mkdir()
    (scope/"fixture.txt").write_text("document",encoding="utf-8")
    (root/"outer.json").write_text('{"cookies":[],"origins":[]}',encoding="utf-8")
    cli("run-code",'async page=>page.context().storageState({path:"blocked.json"})',fail=True)
    cli("run-code",'async page=>browser.newContext({storageState:"outer.json"})',fail=True)
    cli("run-code",'async page=>page.screenshot({path:"../outer.png"})',"--browser-root=browser-files",fail=True)
    assert not (root/"outer.png").exists()
    script=r"""async page=>{
        const ctx=await browser.newContext()
        const p=await ctx.newPage("/first")
        await p.evaluate(()=>{localStorage.setItem("k","stored")})
        const first=await ctx.storageState({path:"saved.json"})
        const newCtx=await browser.newContext({storageState:"saved.json"})
        const copy=await newCtx.storageState()
        const api=await request.newContext({storageState:"saved.json"})
        const apiCopy=await api.storageState({path:"api.json"})
        let errors=0
        try{await ctx.setStorageState("../outer.json")}catch{errors++}
        try{await ctx.storageState({path:"saved.json"})}catch{errors++}
        try{await browser.newContext({storageState:"../outer.json"})}catch{errors++}
        try{await request.newContext({storageState:"../outer.json"})}catch{errors++}
        await ctx.setStorageState({cookies:[],origins:[]})
        await ctx.setStorageState("api.json")
        const actual=await p.evaluate(()=>localStorage.getItem("k"))
        await p.setContent("<input type=file>")
        await p.locator("input").setInputFiles("fixture.txt")
        const text=await p.locator("input").evaluate(el=>el.files[0].text())
        await p.screenshot({path:"ui.png"})
        await newCtx.close()
        await ctx.close()
        await api.dispose()
        return [errors,actual,text,first.origins,copy.origins,apiCopy.origins]
    }"""
    result=cli("run-code",script,"--browser-root=browser-files")["result"]
    assert result[:3]==[4,"stored","document"] and result[3]==result[4]==result[5],result
    assert (scope/"ui.png").read_bytes().startswith(b"\x89PNG")
    assert (scope/"api.json").exists() and not (root/"blocked.json").exists()
    answer=cli("--browser-root","browser-files",'return (await request.newContext({storageState:"saved.json"})).storageState({path:"check.json"})',entry="run")
    assert answer["result"]["origins"]==result[3] and (scope/"check.json").exists()
    cli("tab-select",tab)
    print("Script workspace, uploads, state roundtrip, traversal and no-clobber checks passed.")


def check_origin_storage(cli, tab, engine=None):
    """Exercise a closed site, a live copy and replacement of the original."""
    result=cli("run-code",r"""async page=>{
        const ctx=await browser.newContext({name:"seed"})
        const tab=await ctx.newPage("/first")
        const origin=await tab.evaluate(()=>location.origin)
        const alt=origin.replace("127.0.0.1","localhost")
        const files=async p=>p.evaluate(async()=>{
            const root=await navigator.storage.getDirectory()
            const out=[]
            for await(const name of root.keys())out.push(name)
            return [document.cookie,localStorage.getItem("fixture"),out.sort(),(await indexedDB.databases()).map(x=>x.name)]
        })
        await tab.evaluate(async()=>{
            localStorage.setItem("fixture","source")
            document.cookie="isolated=test; path=/"
            const root=await navigator.storage.getDirectory()
            const dir=await root.getDirectoryHandle("file-data",{create:true})
            await dir.getDirectoryHandle("empty",{create:true})
            const stream=await (await dir.getFileHandle("test.bin",{create:true})).createWritable()
            await stream.write(new Uint8Array([0,255,0,55]))
            await stream.close()
            const r=indexedDB.open("fixture",1)
            r.onupgradeneeded=()=>r.result.createObjectStore("cache").put({n:1},"key")
            await new Promise((yes,no)=>{r.onsuccess=yes;r.onerror=no})
            r.result.close()
        })
        await tab.goto(alt+"/second")
        await tab.evaluate(()=>localStorage.setItem("other","visited"))
        await tab.close()
        const opts={opfs:true,indexedDB:true}
        const state=await ctx.storageState(opts)
        const other=await browser.newContext({storageState:state,name:"clone"})
        const saved=await other.storageState(opts)
        const p=await ctx.newPage(origin)
        const b=await other.newPage(origin)
        const before=[await files(p),await files(b)]
        if(args.credentials)await ctx.credentials.create("localhost")
        let rejected=0
        for(const path of ["../host","a\\b","/absolute","a/..","a//b"]){
            try{
                await ctx.setStorageState({cookies:[],origins:[{origin,localStorage:[],opfs:[{type:"directory",path}]}]})
            }catch{rejected++}
        }
        const intact=await files(p)
        const changed={cookies:[],origins:[{origin,localStorage:[{name:"only",value:"new"}]}]}
        await ctx.setStorageState(changed)
        const after=[await files(p),await files(b)]
        const actual=await ctx.storageState(opts)
        const still=await other.storageState(opts)
        const count=args.credentials?(await ctx.credentials.get()).length:0
        const hidden=await other.request.storageState()
        const bytes=await b.evaluate(async()=>{
            const root=await navigator.storage.getDirectory()
            const dir=await root.getDirectoryHandle("file-data")
            return Array.from(new Uint8Array(await (await (await dir.getFileHandle("test.bin")).getFile()).arrayBuffer()))
        })
        const replacement={cookies:[],origins:[{origin,localStorage:[{name:"replaced",value:"ok"}]}]}
        await other.setStorageState(replacement)
        const newer=await other.storageState()
        await other.close()
        await ctx.close()
        return [before,after,actual.origins,state.origins,saved.origins,still.origins,rejected,intact,count,hidden.origins,bytes,newer.origins]
    }""","--arg="+json.dumps({"credentials":engine is None}))["result"]
    before,after,actual,original,saved,still,rejected,intact,count,hidden,data,newer=result
    initial=["isolated=test","source",["file-data"],["fixture"]]
    assert before==[initial,initial] and after==[["",None,[],[]],initial],result
    assert len(actual)==1 and actual[0]["localStorage"]==[{"name":"only","value":"new"}]
    assert len(original)==2 and original==saved==still
    assert original[0]["opfs"]==[
        {"type":"directory","path":"file-data"},
        {"type":"directory","path":"file-data/empty"},
        {"type":"file","path":"file-data/test.bin","base64":"AP8ANw=="}]
    assert data==[0,255,0,55] and rejected==5 and intact==initial and count==0
    assert all("opfs" not in o and "indexedDB" not in o for o in hidden)
    assert len(newer)==1 and newer[0]["localStorage"]==[{"name":"replaced","value":"ok"}]
    cli("tab-select",tab)
    print("Visited origins, OPFS copies, pre-page state, replacement and sibling isolation passed.")


def check_download_stream(cli, root, tab):
    """Two readers have independent cursors and no authority after deletion."""
    body=r"""async page=>{
        const ctx=await browser.newContext({baseURL:page.url()})
        const p=await ctx.newPage("/first")
        const pending=p.waitForEvent("download")
        await p.evaluate(()=>{const a=document.createElement("a");a.href="/bytes";a.download="one.dat";a.click()})
        const dl=await pending
        await p.close()
        const path=await dl.path()
        const first=await dl.createReadStream()
        const part=await first.read(12)
        const second=await dl.createReadStream()
        let total=0
        for await(const bytes of second)total+=bytes.length
        const last=await first.read()
        const end=await first.read()
        const other=await dl.createReadStream()
        await dl.saveAs("stream-copy.dat")
        await dl.delete()
        let denied=false
        try{await other.read()}catch{denied=true}
        await ctx.close()
        try{await dl.path();denied=false}catch{}
        return [path.endsWith(dl.id()),dl.page()===p,Array.from(part),total,last.length,last[0],last[243],end,second.closed,denied]
    }"""
    workspace=root/("downloads-"+tab)
    workspace.mkdir()
    result=cli("run-code",body,"--browser-root="+workspace.name)["result"]
    assert result==[True,True,list(range(12)),256,244,12,255,None,True,True],result
    assert (workspace/"stream-copy.dat").read_bytes()==bytes(range(256))
    cli("tab-select",tab)
    # Rejection must settle without waiting for a native completion
    # notification. Some engines omit that event on denied transfers.
    refused=cli("run-code",r"""async page=>{
        const ctx=await browser.newContext({acceptDownloads:false,baseURL:page.url()})
        const p=await ctx.newPage("/first")
        const event=p.waitForEvent("download",{timeout:5000})
        await p.evaluate(()=>{const a=document.createElement("a");a.href="/bytes";a.download="blocked.dat";a.click()})
        const dl=await event
        const error=await dl.failure()
        let blocked=false
        try{await dl.path()}catch{blocked=true}
        await ctx.close()
        return [!!error,blocked]
    }""")["result"]
    assert refused==[True,True],refused
    cli("tab-select",tab)
    print("Independent download streams, end of data, file publishing and deletion passed.")


def check_upload_stream(cli,root,tab):
    """No workspace or host path crosses the channel in either direction."""
    work=root/("uploads-"+tab)
    nested=work/"samples"/"nested"
    nested.mkdir(parents=True)
    (nested/"file.bin").write_bytes(b"second")
    (work/"samples"/"file.bin").write_bytes(b"first")
    (work/"empty.bin").write_bytes(b"")
    large=work/"large.dat"
    with large.open("wb") as dest:
        dest.write(b"start")
        dest.seek((11<<20)-3)
        dest.write(b"end")
    os.utime(large,(1700000000,1700000000))
    code=r"""async page=>{
        const ctx=await browser.newContext()
        const p=await ctx.newPage()
        await p.setContent('<input type=file multiple id=input><input type=file webkitdirectory id=dir><div>Zone</div>')
        await p.locator("#input").setInputFiles(["large.dat","empty.bin"])
        const first=await p.locator("#input").evaluate(async input=>{
            const [large,empty]=input.files
            return [large.name,large.size,large.lastModified,await large.slice(0,5).text(),
                    await large.slice(-3).text(),empty.name,empty.size]
        })
        await p.locator("#dir").setInputFiles("samples")
        const names=await p.locator("#dir").evaluate(async input=>
            await Promise.all([...input.files].map(async f=>[f.webkitRelativePath,await f.text()])))
        let blocked=0
        try{await p.locator("#dir").setInputFiles("large.dat")}catch{blocked++}
        try{await p.locator("#input").setInputFiles("samples")}catch{blocked++}
        try{await p.locator("#dir").setInputFiles(["samples","empty.bin"])}catch{blocked++}
        await p.evaluate(()=>{
            document.ondragover=e=>e.preventDefault()
            document.ondrop=e=>window.dropped=[e.dataTransfer.getData("text/plain"),e.dataTransfer.files[0]]
        })
        await p.locator("div").drop({files:"samples/file.bin",data:{"text/plain":"entry"}})
        const drop=await p.evaluate(async()=>[dropped[0],dropped[1].name,await dropped[1].text()])
        await ctx.close()
        return [first,names,blocked,drop]
    }"""
    first,names,blocked,drop=cli("run-code",code,"--browser-root="+work.name)["result"]
    assert first==["large.dat",11<<20,1700000000000,"start","end","empty.bin",0],first
    assert sorted(names)==[["samples/file.bin","first"],["samples/nested/file.bin","second"]],names
    assert blocked==3 and drop==["entry","file.bin","first"],(blocked,drop)
    cli("tab-select",tab)
    print("Large and empty uploads, directory hierarchy, timestamps, validation and file drops passed.")


def check_file_events(cli, root, tab, *, official=False):
    """Use browser-side data transfers and preserve the chooser identity."""
    site=root/("drops-"+tab)
    site.mkdir()
    (site/"real.txt").write_text("from disk",encoding="utf8")
    (site/"test.js").write_text("window.injected=41",encoding="utf8")
    script=r"""async page=>{
        const ctx=await browser.newContext()
        const p=await ctx.newPage()
        await p.setContent('<label for="photo">Add photo</label><input id="photo" type=file multiple>'+
            '<input type=file id="other"><div id="zone">Drag</div><div id="reject">No</div>')
        await p.evaluate(()=>{
            window.historyLog=[]
            for(const ev of ["dragenter","dragover","drop","dragleave","input","change","cancel"]){
                document.addEventListener(ev,e=>{
                    historyLog.push(e.target.id+"-"+e.type)
                    if(e.type==="dragover"&&e.target.id==="zone")e.preventDefault()
                    if(e.type==="drop"){
                        const t=e.dataTransfer
                        window.dropped={files:[...t.files],text:t.getData("text/plain"),url:t.getData("text/uri-list")}
                    }
                })
            }
        })
        const payload={name:"abc.bin",mimeType:"application/example",buffer:new Uint8Array([65,66,67]),lastModified:1234}
        const photo=p.locator("#photo")
        const contents=()=>photo.evaluate(async el=>Promise.all([...el.files].map(async f=>[f.name,f.type,await f.text(),f.lastModified])))
        const get=()=>p.evaluate(async()=>[dropped.text,dropped.url,await Promise.all(dropped.files.map(async f=>[f.name,await f.text()]))])
        await p.locator("label").setInputFiles([payload,{...payload,name:"empty.bin",buffer:new Uint8Array(0)}])
        const added=await contents()
        await photo.setInputFiles([])
        const empty=await contents()
        const open=async selector=>{
            const event=p.waitForEvent("filechooser",{timeout:8000})
            await p.locator(selector).click()
            return await event
        }
        const older=await open("#other")
        const chooser=await open("#photo")
        const values=[chooser.isMultiple(),chooser.page()===p,await chooser.element().getAttribute("id")]
        let errors=0
        try{await older.setFiles(payload)}catch{errors++}
        await chooser.setFiles(payload)
        const held=await contents()
        const third=await open("#photo")
        await third.cancel()
        try{await third.setFiles(payload)}catch{errors++}
        const intact=await contents()
        let zone=p.locator("#zone")
        await zone.drop({files:payload,data:{"text/plain":"item","text/uri-list":"https://example.invalid/"}})
        const memory=await get()
        try{await zone.drop({})}catch{errors++}
        try{await p.locator("#reject").drop({data:{"text/plain":"test"}})}catch(e){
            if(String(e).includes("did not accept"))errors++
        }
        try{await p.locator("#other").setInputFiles([payload,payload])}catch{errors++}
        try{await zone.drop({files:"../forbidden.txt"})}catch{errors++}
        const log=await p.evaluate(()=>historyLog)
        await ctx.close()
        return [added,empty,values,errors,held,intact,memory,log]
    }"""
    result=cli("run-code",script)["result"]
    # Only CyberHand's payload extension carries an arbitrary timestamp.
    # An official peer assigns one on creation. Cancellation must preserve
    # both the prior contents and its exact creation time on either peer.
    if official:
        assert result[4]==result[5],result
        assert all(type(t[-1])==int and t[-1]>0 for t in result[0]+result[4]),result
    times=[result[0][0][-1],result[0][1][-1],result[4][0][-1]] if official else [1234]*3
    base=["abc.bin","application/example","ABC"]
    log=["photo-input","photo-change"]*3+["photo-cancel","zone-dragenter","zone-dragover","zone-drop",
                                          "reject-dragenter","reject-dragover","reject-dragleave"]
    assert result==[[base+[times[0]],["empty.bin","application/example","",times[1]]],[],[True,True,"photo"],6,
                    [base+[times[2]]],[base+[times[2]]],
                    ["item","https://example.invalid/",[["abc.bin","ABC"]]],log],result
    disk=cli("run-code",r"""async page=>{
        const ctx=await browser.newContext()
        const p=await ctx.newPage()
        await p.setContent("<button>Zone</button>")
        await p.evaluate(()=>{
            document.ondragover=e=>e.preventDefault()
            document.ondrop=e=>{window.file=e.dataTransfer.files[0]}
        })
        await p.locator("button").drop({files:"real.txt"})
        const data=await p.evaluate(async()=>[file.name,await file.text()])
        // Event dictionaries borrow renderer objects. A second event
        // must receive the exact DataTransfer mutated by the first.
        await p.evaluate(()=>{
            document.ondragstart=e=>e.dataTransfer.setData("text/plain","shared")
            document.ondrop=e=>window.payload=e.dataTransfer.getData("text/plain")
            document.onwheel=e=>window.delta=e.deltaY
        })
        const dataTransfer=await p.evaluateHandle(()=>new DataTransfer())
        await (await p.$("button")).dispatchEvent("dragstart",{dataTransfer})
        await p.locator("button").dispatchEvent("drop",{dataTransfer})
        await p.dispatchEvent("button","wheel",{deltaY:72})
        data.push(await p.evaluate(()=>[window.payload,window.delta]))
        // A path is resolved in the authorized file root. The resulting
        // node and the inline stylesheet both belong to this document.
        const script=await p.addScriptTag({path:"test.js",type:"module"})
        await p.waitForFunction("window.injected===41")
        const sheet=await p.addStyleTag({content:"button{color:rgb(1,2,3)}"})
        data.push(await script.evaluate(el=>[el.tagName,el.type,!el.src]),
            await sheet.evaluate(el=>[el.tagName,getComputedStyle(document.querySelector("button")).color]))
        await sheet.evaluate(el=>el.remove())
        data.push(await sheet.evaluate(el=>el.isConnected))
        await Promise.all([script.dispose(),sheet.dispose()])
        await ctx.close()
        return data
    }""","--browser-root="+site.name)["result"]
    assert disk==["real.txt","from disk",["shared",72],["SCRIPT","module",True],
                  ["STYLE","rgb(1, 2, 3)"],False],disk
    child=cli("run-code",r"""async page=>{
        const ctx=await browser.newContext()
        const p=await ctx.newPage()
        await p.setContent('<iframe name="child" srcdoc="<input id=photo type=file>"></iframe>')
        const input=p.frameLocator("iframe").locator("#photo")
        const seen=[]
        p.once("filechooser",async chooser=>{
            const element=chooser.element()
            seen.push(chooser.page()===p,chooser.isMultiple(),await element.getAttribute("id"))
            await chooser.setFiles("real.txt")
        })
        await input.click()
        await expect.poll(()=>input.evaluate(e=>e.files.length),{timeout:8000}).toBe(1)
        const files=await input.evaluate(async e=>Promise.all([...e.files].map(f=>f.text())))
        await ctx.close()
        return [seen,files]
    }""","--browser-root="+site.name)["result"]
    assert child==[[True,False,"photo"],["from disk"]],child
    cli("tab-select",tab)
    print("In-memory uploads, file selection, stale choosers, drop acceptance and scoped paths passed.")


def check_locator_defaults(cli):
    """Visibility, positions and string selectors follow the selected context."""
    values=cli("run-code",r"""async page=>{
        const ctx=await browser.newContext({locateOnlyVisible:true,strictSelectors:true})
        const p=await ctx.newPage()
        await p.setContent('<section hidden><button data-key="item">A</button></section>'+
            '<section><button data-key="item" onclick="this.dataset.hit=1">B<span>!</span></button></section>'+
            '<iframe srcdoc="<b hidden>inner</b><b>inner</b>"></iframe>')
        const buttons=p.locator("button")
        const hidden=buttons.filter({visible:false})
        const values=[await buttons.count(),await buttons.allTextContents(),await buttons.first().textContent(),
            await hidden.first().textContent(),await buttons.nth(1).count(),
            await p.locator("section >> nth=0 >> button").textContent(),
            await p.locator("body").filter({has:buttons.first().getByText("!")}).count(),
            await buttons.and(p.locator("[data-key]")).or(p.locator("a")).count(),
            await p.frameLocator("iframe").first().locator(p.getByText("inner")).count()]
        await buttons.click()
        values.push(await buttons.evaluate(node=>node.dataset.hit),await hidden.evaluate(node=>node.textContent))
        const rejects=fn=>fn().then(()=>false,e=>/strict/i.test(e.message))
        values.push(await rejects(()=>p.textContent("button")),await rejects(()=>p.$("button")),
            (await p.$$("button")).length,await p.$$eval("button",els=>els.map(el=>el.textContent)),
            await p.textContent("button",{strict:false}),await p.$eval("button",el=>el.textContent,null,{strict:false}))
        const other=await browser.newContext({strictSelectors:false})
        const q=await other.newPage()
        await q.setContent("<i>alpha</i><i>beta</i>")
        values.push(await q.innerText("i"),await rejects(()=>q.innerText("i",{strict:true})),
            await rejects(()=>q.locator("i").innerText()),await q.locator("i").count())
        await other.close()
        await ctx.close()
        await page.bringToFront()
        return values
    }""")["result"]
    assert values==[1,["B!"],"B!","A",0,"B!",1,1,1,"1","A",True,True,2,["A","B!"],"A","A",
                    "alpha",True,True,2],values
    print("Context strictness, explicit visibility, positions and nested locator defaults passed.")


def check_scoped_locators(cli, tab):
    """Resolve each branch in its own parent and release only owned highlights."""
    result=cli("run-code", r"""async page=>{
        const ctx=await browser.newContext()
        const p=await ctx.newPage()
        await p.setContent('<table><tr><td>A</td><td data-qa="name">Almond</td></tr>'+
            '<tr><td>B</td><td data-qa="name">Berry</td></tr></table>'+
            '<iframe srcdoc="<div>inside</div>"></iframe>')
        const rows=p.getByRole("row")
        const cells=p.getByRole("cell")
        const original=p.getByTestId("name")
        selectors.setTestIdAttribute("data-qa")
        const scoped=cells.nth(1).within(rows)
        await expect(scoped).toHaveText(["Almond","Berry"])
        const alias=p.mainFrame().getByTestId("name").and(scoped)
        const nested=await alias.allInnerTexts()
        const second=await scoped.nth(1).elementHandle()
        const filtered=await rows.filter({has:second}).allTextContents()
        const union=await original.or(second).allTextContents()
        await second.dispose()
        const marks=()=>p.evaluate(()=>Array.from(document.querySelectorAll("[data-cyberhand-highlight]"),
            box=>[box.style.outlineColor,box.style.borderRadius,getComputedStyle(box).pointerEvents]))
        const all=await scoped.highlight({style:{outlineColor:"blue",borderRadius:"3px"}})
        const first=await marks()
        const later=await scoped.last().highlight({style:"outline-color:green"})
        await all.dispose()
        await all.dispose()
        const replaced=await marks()
        await scoped.last().hideHighlight()
        const hidden=await marks()
        await rows.highlight()
        await p.hideHighlight()
        const cleared=await marks()
        const q=await ctx.newPage()
        let errors=0
        try{rows.and(q.locator("div"))}catch{errors++}
        try{cells.within(p.frameLocator("iframe").locator("div"))}catch{errors++}
        const same=await p.frameLocator("iframe").locator("div").or(p.frameLocator("iframe").locator("em")).innerText()
        await ctx.close()
        return [nested,filtered,union,first,replaced,hidden,cleared,errors,same]
    }""")["result"]
    assert result==[["Almond","Berry"],["BBerry"],["Berry"],[["blue","3px","none"]]*2,
                    [["green","","none"]],[],[],2,"inside"],result
    cli("tab-select",tab)
    # Duplicate values require the real option node. The returned
    # multi-select values follow DOM order and contain no duplicates.
    choices=cli("run-code",r"""async page=>{
        const p=await page.context().newPage()
        try{
            await p.setContent('<select><option value=x>first</option><option value=x>second</option><option value=y label="Last   choice">third</option></select>')
            const field=p.locator("select")
            const second=await p.$("option:nth-child(2)")
            await field.selectOption(second)
            const index=await field.evaluate(el=>el.selectedIndex)
            await field.evaluate(el=>el.multiple=true)
            return [index,await field.selectOption(["Last choice","x","x"]),await field.selectOption(null)]
        }finally{await p.close();await page.bringToFront()}
    }""")["result"]
    assert choices==[1,["x","y"],[]],choices
    print("Per-parent queries, handle filters, selection, test IDs, highlights and frame checks passed.")


def check_page_storage(cli, tab):
    """A retained handle follows its own page across origins and tab selection."""
    result=cli("run-code", r"""async page=>{
        const ctx=await browser.newContext()
        const one=await ctx.newPage("/first")
        const local=one.localStorage
        const session=one.sessionStorage
        const origin=await one.evaluate(()=>location.origin)
        await one.evaluate(()=>{Storage.prototype.getItem=()=>"substituted"})
        await local.setItem("","")
        await local.setItem("__proto__","original")
        await session.setItem("value","private")
        const two=await ctx.newPage("/other")
        const first=[await two.localStorage.getItem("__proto__"),await two.sessionStorage.getItem("value"),
            await local.getItem(""),await session.items()]
        await two.localStorage.setItem("__proto__","shared")
        await local.removeItem("")
        await local.removeItem("")
        await one.goto(origin.replace("127.0.0.1","localhost"))
        const change=[await local.items(),await session.items()]
        await one.goto(origin)
        const back=[await local.items(),await session.items()]
        await session.clear()
        await two.localStorage.clear()
        const cleared=[await local.items(),await session.getItem("value")]
        await ctx.setUserAgent("CyberHand Test/1.0")
        const ua=await one.evaluate(()=>navigator.userAgent)
        const third=await ctx.newPage("/third")
        const next=await third.evaluate(()=>navigator.userAgent)
        await ctx.addCookies(["old_A","old_B","current"].map((name,i)=>({
            name,value:String(i),domain:"127.0.0.1",path:i===1?"/other":"/",
            secure:true,sameSite:"None",partitionKey:"https://localhost"
        })))
        await ctx.clearCookies({name:/^OLD_/i,domain:/^127\./,path:"/"})
        const remaining=(await ctx.cookies([])).map(c=>[c.name,c.partitionKey]).sort()
        await ctx.clearCookies({path:/^\/o/})
        const keep=(await ctx.cookies()).map(c=>c.name)
        await ctx.close()
        return [first,change,back,cleared,ua,next,remaining,keep]
    }""")["result"]
    private=[{"name":"value","value":"private"}]
    assert result==[["original",None,"",private],[[],[]],[[{"name":"__proto__","value":"shared"}],private],
                    [[],None],"CyberHand Test/1.0","CyberHand Test/1.0",
                    [["current","https://localhost"],["old_B","https://localhost"]],["current"]],result
    cli("tab-select",tab)
    print("Web Storage handles, cookie filters, partitions and context user agents passed.")


def check_database_state(cli, tab, engine=None):
    """Preserve structured values, old files and empty databases across restores."""
    result=cli("run-code", r"""async page=>{
        const ctx=await browser.newContext({name:"records"})
        const p=await ctx.newPage("/first")
        await p.evaluate(async files=>{
            const db=await new Promise((yes,no)=>{
                const open=indexedDB.open("records",3)
                open.onupgradeneeded=()=>{
                    const compound=open.result.createObjectStore("users",{keyPath:["site","id"]})
                    compound.createIndex("lookup",["alias","site"],{unique:true})
                    compound.put({alias:"guest",site:"local",id:0,data:new Uint8Array([1,2,3]).buffer})
                    const items=open.result.createObjectStore("items")
                    const dates=[new Date(87000),new Date(98000)]
                    const map=new Map([["dates",dates]])
                    const graph={map,dates,set:new Set([3,5,7]),large:53n,pattern:/[a-z]+/iu,zero:-0,
                        nan:NaN,parts:new Int32Array([11,12,13]).subarray(1),
                        file:files?new File(["contents"],"local.txt",{type:"text/plain",lastModified:7100}):null}
                    graph.self=graph
                    graph.same=graph.set
                    graph["other"]={["__proto__"]:{safe:1}}
                    items.put(graph,new Date(60123))
                    for(const [key,value] of [[0,""],["",false],[1,null],[2,undefined],[3,Infinity],[4,-Infinity]])
                        items.put(value,key)
                    for(const T of [Int8Array,Uint8Array,Uint8ClampedArray,Int16Array,Uint16Array,Int32Array,
                            Uint32Array,...(globalThis.Float16Array?[Float16Array]:[]),Float32Array,Float64Array,BigInt64Array,BigUint64Array]){
                        const values=T.name.startsWith("Big")?[1n,2n,3n]:[1,2,3]
                        items.put(new T(values).subarray(1),T.name)
                    }
                }
                open.onsuccess=()=>yes(open.result)
                open.onerror=()=>no(open.error)
            })
            db.close()
        },args.files)
        const state=await ctx.storageState({indexedDB:true})
        const dbs=state.origins[0].indexedDB
        const schema=dbs[0].stores.find(s=>s.name==="users")
        const keys=[schema.keyPathArray,schema.indexes[0].keyPathArray]
        const release=p=>p.evaluate(()=>new Promise((yes,no)=>{
            const req=indexedDB.deleteDatabase("records")
            req.onerror=()=>no(req.error)
            req.onblocked=()=>no(Error("export left a database open"))
            req.onsuccess=()=>yes(true)
        }))
        await release(p)
        const copy=await browser.newContext({storageState:state})
        const snapshot=await copy.storageState({indexedDB:true})
        const b=await copy.newPage("/read")
        async function inspect(p) {
            return p.evaluate(async()=>{
                const read=r=>new Promise((yes,no)=>{r.onsuccess=()=>yes(r.result);r.onerror=()=>no(r.error)})
                const db=await read(indexedDB.open("records"))
                const tx=db.transaction(["users","items"])
                const store=tx.objectStore("items")
                const user=await read(tx.objectStore("users").index("lookup").get(["guest","local"]))
                const graph=await read(store.get(new Date(60123)))
                const vals=await Promise.all([0,"",1,2,3,4].map(k=>read(store.get(k))))
                const arrays=(await read(store.getAll())).filter(ArrayBuffer.isView)
                db.close()
                return [user.id,Array.from(new Uint8Array(user.data)),graph.self===graph,graph.same===graph.set,
                    graph.map.get("dates")===graph.dates,graph.dates[0].getTime(),Object.is(graph.zero,-0),
                    Number.isNaN(graph.nan),graph.large===53n,graph.pattern.flags,Array.from(graph.parts),
                    Object.hasOwn(graph.other,"__proto__") && graph.other.__proto__.safe===1,
                    graph.file?.name??null,graph.file?await graph.file.text():null,graph.file?.lastModified??null,
                    vals[0]==="" && vals[1]===false && vals[2]===null && vals[3]===undefined && vals[4]===Infinity && vals[5]===-Infinity,
                    arrays.length===(globalThis.Float16Array?12:11),arrays.every(a=>a.length===2 && Number(a[0])===2 && Number(a[1])===3)]
            })
        }
        const before=await inspect(b)
        const invalid=JSON.parse(JSON.stringify(state))
        invalid.origins[0].indexedDB[0].stores[0].records=[{key:"wrong",valueEncoded:{ref:987}}]
        let rejected=false
        try{await copy.setStorageState(invalid)}catch{rejected=true}
        if(!args.files){
            // WebKit can open this schema but cannot persist binary
            // objects in ephemeral stores. Reject them before clearing.
            for(const blob of [{b:"AQI="},{b:"AwQ=",name:"text.txt",lastModified:0}]){
                invalid.origins[0].indexedDB[0].stores[0].records=[{key:"file",valueEncoded:["a",{blob}]}]
                let refused=false
                try{await copy.setStorageState(invalid)}catch(e){refused=String(e).includes("Blob and File")}
                if(!refused)throw Error("missing WebKit binary object validation")
            }
        }
        const intact=await inspect(b)
        await ctx.setStorageState(state)
        const after=await inspect(p)
        // An export error on a live cursor must also release its connection.
        await b.evaluate(async()=>{
            const read=r=>new Promise((yes,no)=>{r.onsuccess=()=>yes(r.result);r.onerror=()=>no(r.error)})
            const db=await read(indexedDB.open("records"))
            let nested="bottom"
            for(let i=0;i<90;i++)nested=[nested]
            await read(db.transaction("items","readwrite").objectStore("items").put(nested,"deep"))
            db.close()
        })
        let limited=false
        try{await copy.storageState({indexedDB:true})}catch(err){limited=String(err).includes("nesting limit")}
        if(!limited)throw Error("missing database export limit")
        await release(b)
        // Import an earlier storage file with sparse reference numbers.
        // Re-export into another context using the compact array encoding.
        const old={cookies:[],origins:[{origin:state.origins[0].origin,localStorage:[],indexedDB:[
            {name:"empty",version:8,stores:[]},
            {name:"legacy",version:5,stores:[{name:"cart",indexes:[],autoIncrement:false,records:[{
                keyEncoded:{d:"2025-03-14T00:00:00.000Z"},
                valueEncoded:{id:21,o:[
                    {k:"nested",v:{id:38,a:["item",{bi:"9007199254740993"}]}},
                    {k:"owner",v:{ref:21}},
                    {k:"alias",v:{id:50,m:[{k:"copy",v:{ref:38}}]}},
                    {k:"group",v:{id:77,s:[{ref:21}]}}
                ]}
            }]}]}
        ]}]}
        await copy.setStorageState(old)
        const modern=await copy.storageState({indexedDB:true})
        const [empty,legacy]=modern.origins[0].indexedDB
        const encoded=legacy.stores[0].records[0].valueEncoded
        await ctx.setStorageState(modern)
        const imported=await p.evaluate(async()=>{
            const read=q=>new Promise((yes,no)=>{q.onerror=()=>no(q.error);q.onsuccess=()=>yes(q.result)})
            const db=await read(indexedDB.open("legacy"))
            const obj=await read(db.transaction("cart").objectStore("cart").get(new Date("2025-03-14")))
            db.close()
            return [obj.nested[1]===9007199254740993n,obj.owner===obj,obj.alias.get("copy")===obj.nested,obj.group.has(obj)]
        })
        await ctx.close()
        await copy.close()
        return [before,intact,after,rejected,JSON.stringify(state)===JSON.stringify(snapshot),keys,empty,encoded[0],imported]
    }""", "--arg="+json.dumps({"files":engine!="webkit"}))["result"]
    expected=[0,[1,2,3],True,True,True,87000,True,True,True,
              "iu",[12,13],True,"local.txt","contents",7100,True,True,True]
    if engine=="webkit":
        # Nonpersistent WebKit object stores reject Blob/File writes.
        expected[12:15]=[None]*3
    assert result==[expected,expected,expected,True,True,[["site","id"],["alias","site"]],
                    {"name":"empty","version":8,"stores":[]},"o",[True]*4],result
    cli("tab-select",tab)
    print("IndexedDB structured values, key paths, connection release and old files passed.")


def check_credentials(cli, root, tab):
    """Only loopback and temporary test contexts participate in registration."""
    cli("credentials-create", "localhost", "--options={\"signCount\":-1}", fail=True)
    item=cli("credentials-create","localhost")["result"]
    assert "privateKey" not in item and item["signCount"]==0
    assert cli("credentials-get","localhost")["result"]==[item]
    assert cli("credentials-get","example.invalid")["result"]==[]
    cli("state-save","fixtures.json","--credentials")
    exported=json.loads((root/"fixtures.json").read_bytes())
    assert exported["credentials"][0]["privateKey"]
    cli("credentials-delete",item["id"])
    assert cli("credentials-get")["result"]==[]
    result=cli("run-code",r"""async page=>{
        const origin=(await page.evaluate(()=>location.origin)).replace("127.0.0.1","localhost")
        const ctx=await browser.newContext({name:"virtual"})
        const created=await ctx.credentials.create("localhost")
        const first=await ctx.newPage(origin)
        await ctx.credentials.install()
        const second=await ctx.newPage(origin)
        async function use(p,id) {
            await p.bringToFront()
            return p.evaluate(async id=>{
                const credential=await navigator.credentials.get({publicKey:{
                    rpId:"localhost",challenge:new Uint8Array(32),timeout:2000,userVerification:"required",
                    allowCredentials:[{type:"public-key",id:Uint8Array.fromBase64(id,{alphabet:"base64url"})}]
                }})
                return [credential.id===id,new DataView(credential.response.authenticatorData).getUint32(33),credential.authenticatorAttachment]
            },id)
        }
        const out=[await use(first,created.id),(await ctx.credentials.get())[0].signCount,await use(second,created.id)]
        await first.bringToFront()
        const reg=await first.evaluate(async()=>{
            const result=await navigator.credentials.create({publicKey:{
                rp:{name:"Local test",id:"localhost"},user:{id:new Uint8Array([7,8,9]),name:"demo",displayName:"Demo"},
                challenge:new Uint8Array(32),pubKeyCredParams:[{type:"public-key",alg:-7}],
                authenticatorSelection:{residentKey:"required",userVerification:"required"},timeout:2500
            }})
            return result.id
        })
        out.push((await ctx.credentials.get({id:reg}))[0]?.userHandle)
        out.push(await use(second,reg))
        const saved=await ctx.storageState()
        if("credentials" in saved)throw Error("Unexpected credentials in default state")
        const state=await ctx.storageState({credentials:true})
        out.push(state.credentials.length,state.credentials.map(i=>i.signCount).sort())
        const other=await browser.newContext({name:"copy",storageState:state})
        out.push((await other.credentials.get()).length)
        const fresh=await other.newPage(origin)
        out.push(await use(fresh,reg))
        const popup=first.waitForEvent("popup",{timeout:4000})
        await first.evaluate(()=>{window.open("/registered")})
        const child=await popup
        await child.waitForLoadState()
        out.push(await use(child,created.id))
        await ctx.credentials.delete(reg)
        out.push((await ctx.credentials.get()).length,(await other.credentials.get()).length)
        await other.credentials.delete(reg)
        const copy=await other.credentials.create("localhost",state.credentials.find(item=>item.id===reg))
        out.push(copy.id===reg,copy.signCount)
        await ctx.close()
        await other.close()
        return out
    }""")["result"]
    assert result==[[True,1,"platform"],1,[True,2,"platform"],"BwgJ",[True,2,"platform"],
                    2,[2,2],2,[True,3,"platform"],[True,3,"platform"],1,2,True,2],result
    cli("tab-select",tab)
    print("Virtual registration, counters, filtering, popup, state copies and deletion passed.")


def check_clock(cli, first):
    """Exercise one timeline across live and future document realms."""
    assert cli("clock-status")["result"] is None
    cli("clock-install", "0")
    cli("clock-install", "0", fail=True)
    paused = cli("clock-pause-at", "10000")["result"]
    assert paused["paused"] and paused["timeOrigin"] == 0 and paused["ticks"] == 10000
    cli("clock-pause-at", "100", fail=True)
    cli("clock-run-for", "05:78", fail=True)
    cli("clock-set-system-time", "invalid", fail=True)
    cli("clock-run-for", "0.5")
    assert cli("eval", "[Date.now(),performance.now()]")["result"] == [10001, 10001]
    result = cli("run-code", r"""async page => {
        const c = page.clock
        const pending = page.evaluate(async () => {
            const start = Date.now()
            await new Promise(r => setTimeout(r, 100))
            return [start, Date.now()]
        })
        await page.context().clock.runFor(100)
        const pair = await pending
        const init = await page.addInitScript(() => {
            window.initCount = (window.initCount || 0) + 1
            window.initial = [Date.now(), performance.now()]
            setTimeout(() => window.fired = true, 0)
        })
        await c.runFor(5)
        await page.goto("/first")
        await page.waitForTimeout(40)
        const before = await page.evaluate(() => [initial, Date.now(), !!window.fired, initCount])
        await c.runFor(0)
        const after = await page.evaluate(() => window.fired)
        await init.dispose()
        const second = await page.context().newPage("/second")
        const opened = page.waitForEvent("popup", {timeout:3500})
        await page.evaluate(() => {window.open("/popup")})
        const popup = await opened
        await popup.waitForLoadState()
        await page.goto("/recorder")
        const frame = page.frame("other")
        await frame.evaluate(() => {window.q=[];setTimeout(() => q.push(Date.now()), 25)})
        await c.runFor(89)
        const times = [await page.evaluate(() => Date.now()),
            await frame.evaluate(() => [Date.now(), performance.now(), q]),
            await second.evaluate(() => Date.now()), await popup.evaluate(() => Date.now())]
        await second.close()
        await popup.close()
        const other = await browser.newContext()
        await other.clock.pauseAt("1970-01-01T00:00:05Z")
        const fresh = await other.newPage("/isolated")
        await c.fastForward("01:00")
        const isolated = await fresh.evaluate(() => [Date.now(), performance.now()])
        await other.close()
        await page.bringToFront()
        return [pair, before, after, times, isolated, await page.evaluate(() => Date.now())]
    }""")["result"]
    assert result == [[10001, 10101], [[10106, 10106], 10106, False, 1], True,
                      [10195, [10195, 10195, [10131]], 10195, 10195], [5000, 0], 70195], result

    result = cli("run-code", r"""async page => {
        const c = page.clock
        await page.goto("/first")
        await page.evaluate(() => {
            window.q = []
            window.i = setInterval(() => q.push(Date.now()), 50)
            const skip = setTimeout(() => q.push("cancelled"), 40)
            clearTimeout(skip)
            setTimeout(async () => {
                q.push("outer")
                await Promise.resolve()
                setTimeout(() => q.push("inner"), 0)
            }, 100)
            const signal = AbortSignal.any([AbortSignal.timeout(120)])
            signal.onabort = () => q.push(signal.reason.name)
            requestAnimationFrame(t => q.push(t))
            requestIdleCallback(() => q.push("idle"))
        })
        await c.runFor(100)
        const at = await page.evaluate(() => q.slice())
        await c.runFor(25)
        await c.fastForward(1000)
        const later = await page.evaluate(() => {clearInterval(i); return q.slice()})
        await c.setSystemTime(new Date("2024-02-01T00:00:00Z"))
        const system = await page.evaluate(() => [new Date().toISOString(), performance.now(),
            new Date(10).getTime(), new Date() instanceof Date, typeof Date(),
            globalThis.Temporal ? Temporal.Now.plainDateISO("UTC").toString() : null])
        await c.setFixedTime(200)
        await page.evaluate(() => {window.n=0; window.i=setInterval(()=>n++,10000)})
        await c.runFor("02:34:10")
        const count = await page.evaluate(() => {clearInterval(i);return [n,Date.now()]})
        const failed = []
        for (const bad of [NaN, Infinity, -1, "01:00:00:00"]) {
            try {await c.runFor(bad)} catch (e) {failed.push(true)}
        }
        const errors = []
        page.on("pageerror", e => errors.push(e.message))
        await page.evaluate(() => {
            // Chromium may sanitize error details from injected code.
            // Count native events here and check messages via the page.
            window.caught=0
            window.addEventListener("error", () => caught++)
            setTimeout(()=>{throw Error("first")},10)
            setTimeout(()=>{throw Error("second")},20)
        })
        let error = ""
        try {await c.runFor(25)} catch (e) {error = e.message}
        return [at, later, system, count, failed.length, error.includes("first"),
                await page.evaluate(() => caught), errors, (await page.pageErrors()).map(e=>e.message)]
    }""")["result"]
    expected = ["idle", 70208, 70245, 70295, "outer"]
    assert result[0] == expected and result[1] == expected + ["inner", "TimeoutError", 71320], result
    assert result[2][:5] == ["2024-02-01T00:00:00.000Z", 71320, 10, True, "string"]
    assert result[2][5] in ("2024-02-01", None)
    assert result[3:] == [[925, 200], 4, True, 2, ["first", "second"], ["first", "second"]], result
    cli("clock-set-system-time", "1970-01-02")
    cli("clock-resume")
    cli("eval", "new Promise(r=>setTimeout(r,30))")
    assert cli("eval", "Date.now()")["result"] >= 86400030
    cli("clock-reset")
    cli("clock-set-fixed-time", "10")
    assert cli("eval", "new Promise(r=>setTimeout(()=>r(Date.now()),20))")["result"] == 10
    cli("clock-reset")
    assert cli("eval", "Date.now()", "--tab=" + first)["result"] > 1_000_000_000_000
    print("Clock realms, nested timers, microtasks, errors, jumps, fixed time and restore passed.")


def check_coverage(cli, root, first):
    """The two collectors have independent, tab-local lifetimes."""
    cli("coverage-stop", "js", fail=True)
    cli("coverage-start", "js")
    cli("coverage-start", "js", fail=True)
    cli("run-code", "async page => page.coverage.stopJSCoverage()", fail=True)
    cli("coverage-start", "css", "--reset-on-navigation=false")
    cli("coverage-start", "css", fail=True)
    cli("eval", r"""(() => {
        const css = [
            "@media screen { body{color:red} .unused{color:blue} } /*# sourceURL=media.css */",
            ".unused{color:red} /*# sourceURL=never.css */",
            "body{margin:20px}"
        ]
        for (const rule of css) {
            const sheet = document.createElement("style")
            sheet.textContent = rule
            document.head.append(sheet)
        }
        eval("debugger;function testPath(n){return n ? 1 : 2};testPath(true)\n//# sourceURL=fixture.js")
        return getComputedStyle(document.body).margin
    })()""")
    cli("tab-new", "/other-tab")
    cli("coverage-stop", "js", fail=True)
    cli("coverage-stop", "css", fail=True)
    cli("coverage-start", "js")
    cli("eval", r'eval("document.title\n//# sourceURL=other.js")')
    other = cli("coverage-stop", "js")["result"]
    assert any(s["url"] == "other.js" for s in other)
    assert not any(s["url"] == "fixture.js" for s in other)
    cli("tab-close")
    cli("tab-select", first)
    receipt = cli("coverage-stop", "js", "counts.json")["result"]
    file = root / "counts.json"
    assert receipt["bytes"] == file.stat().st_size and receipt["mime"] == "application/json"
    scripts = json.loads(file.read_bytes())
    assert all(s["url"] not in ("", "other.js") for s in scripts)
    script, = [s for s in scripts if s["url"] == "fixture.js"]
    assert script["scriptId"] and "testPath(true)" in script["source"]
    fn, = [f for f in script["functions"] if f["functionName"] == "testPath"]
    assert fn["isBlockCoverage"] and [r["count"] for r in fn["ranges"]] == [1, 0], fn

    cli("goto", "/new-document")
    sheets = cli("coverage-stop", "css")["result"]
    assert {s["url"] for s in sheets} == {"never.css", "media.css"}, sheets
    for sheet in sheets:
        values = [sheet["text"][r["start"]:r["end"]] for r in sheet["ranges"]]
        assert values == (["screen ", "body{color:red}"] if sheet["url"] == "media.css" else []), sheet

    # Page eval and locator implementation details must not pollute
    # reports even when the site's anonymous scripts are requested.
    report = cli("run-code", r"""async page => {
        const c = page.coverage
        await c.startJSCoverage({reportAnonymousScripts:true})
        await c.startCSSCoverage()
        await page.evaluate(() => {
            eval("function visited(){return 7};visited()")
            const style = document.createElement("style")
            style.textContent = "body{margin:7px} /*# sourceURL=transient.css */"
            document.head.append(style)
        })
        await page.locator("button").count()
        const scripts = await c.stopJSCoverage()
        await c.startJSCoverage()
        await page.evaluate(() => eval("void 0\n//# sourceURL=old.js"))
        await page.goto("/first")
        const css = await c.stopCSSCoverage()
        const js = await c.stopJSCoverage()
        await c.startJSCoverage()
        await c.startCSSCoverage()
        return [scripts.filter(s => !s.url).map(s => s.source), css, js.map(s => s.url)]
    }""")["result"]
    assert report[:2] == [["function visited(){return 7};visited()"], []], report
    assert len(report[2]) == 1 and report[2][0].endswith("/first"), report
    for kind in ("js", "css"):
        cli("coverage-start", kind)
        cli("coverage-stop", kind, "counts.json", fail=True)
        cli("coverage-stop", kind)
    print("Coverage counts, CSS ranges, navigation, tabs and script cleanup passed.")


def check_storage_copy(cli, tab, engine):
    """Visit an origin with an active worker, then export it with no live page."""
    hits = len(Page.visits)
    state = cli("run-code", r"""async page=>{
        const origin=await page.evaluate(()=>location.origin)
        const seed={cookies:[{url:origin+"/",name:"test",value:"one"}],
            origins:[{origin,localStorage:[{name:"token",value:"source"}]}]}
        const ctx=await browser.newContext({storageState:seed})
        const guard=await ctx.addInitScript(()=>{
            if(location.pathname==="/")localStorage.setItem("unexpected-init","ran")
        })
        const before=await ctx.storageState()
        const p=await ctx.newPage(origin+"/first")
        const data=await p.evaluate(()=>[first[1],document.cookie])
        await p.evaluate(async()=>{
            await navigator.serviceWorker.register("/storage-worker.js")
            await navigator.serviceWorker.ready
            const r=indexedDB.open("fixture",1)
            r.onupgradeneeded=()=>r.result.createObjectStore("cache").put({n:1},"key")
            await new Promise((yes,no)=>{r.onsuccess=yes;r.onerror=no})
            r.result.close()
        })
        await p.close()
        const opts={indexedDB:true,opfs:true}
        const state=await ctx.storageState(opts)
        await guard.dispose()
        const clone=await browser.newContext({storageState:state})
        const q=await clone.newPage(origin+"/first")
        const info=await q.evaluate(async()=>[first[1],(await indexedDB.databases()).map(o=>o.name)])
        await ctx.setStorageState({cookies:[],origins:[]})
        const cleared=await ctx.storageState(opts)
        const intact=await clone.storageState(opts)
        let rejected=false
        try {
            const files=[{type:"directory",path:"folder"}]
            await clone.setStorageState({cookies:[],origins:[{origin,localStorage:[],opfs:files}]})
        }catch(e){
            if(!String(e).includes("private WebKit contexts"))throw e
            rejected=true
        }
        const remaining=await clone.storageState(opts)
        await clone.close()
        await ctx.close()
        return [before.origins,data,info,state.origins,cleared,intact.origins,rejected,remaining.origins]
    }""")["result"]
    before,data,info,original,cleared,copy,rejected,remaining=state
    assert before[0]["localStorage"]==[{"name":"token","value":"source"}],state
    assert original[0]["localStorage"]==before[0]["localStorage"],state
    assert data==["source","test=one"] and info==["source",["fixture"]],state
    assert original==copy and cleared=={"cookies":[],"origins":[]},state
    assert rejected==(engine=="webkit"),state
    if rejected:
        assert remaining==original,state
    else:
        assert remaining[0]["opfs"]==[{"type":"directory","path":"folder"}],state
    assert not {"/","/unexpected-storage-fetch"}.intersection(Page.visits[hits:]),Page.visits[hits:]
    cli("tab-select",tab)
    print("Closed origins, Service Worker isolation and independent login copies passed.")


def check_context_cookies(cli, engine, tab):
    """Observe the browser jar, the document and the Rust client separately."""
    result=cli("run-code", r"""async page=>{
        const origin=await page.evaluate(()=>location.origin)
        const ctx=await browser.newContext()
        const tab=await ctx.newPage(origin+"/first")
        const expiry=Math.floor(Date.now()/1000)+7200
        await ctx.addCookies([
            {name:"token",value:"first",url:origin+"/",httpOnly:true,expires:expiry},
            {name:"token",value:"other",domain:"127.0.0.1",path:"/other"},
            {name:"session",value:"test",url:origin+"/"}
        ])
        const first=await ctx.cookies(origin+"/first")
        const token=first.find(c=>c.name==="token")
        const doc=await tab.evaluate(()=>document.cookie)
        await ctx.clearCookies({name:/^TOKEN$/i,path:"/"})
        const after=(await ctx.cookies()).map(c=>c.value).sort()
        await ctx.request.get(origin+"/api-login")
        const login=await tab.evaluate(()=>document.cookie)
        const secret=(await ctx.cookies()).find(c=>c.name==="secret")
        await ctx.clearCookies()
        let rejected=false
        try {
            await ctx.addCookies([{name:"chip",value:"partition",secure:true,sameSite:"None",
                domain:"127.0.0.1",path:"/",partitionKey:"https://localhost"}])
        } catch (e) {
            if(!String(e).includes("partitioned cookies"))throw e
            rejected=true
        }
        const partitions=(await ctx.cookies()).map(c=>c.partitionKey)
        await ctx.close()
        return [first.length,token.httpOnly,token.expires===expiry,doc,after,
            login.includes("other=two"),login.includes("secret"),secret.httpOnly,rejected,partitions]
    }""")["result"]
    assert result[:8] == [2,True,True,"session=test",["other","test"],True,False,True],result
    unsupported=engine=="firefox" or (engine=="webkit" and sys.platform!="darwin")
    assert result[8:] == ([True,[]] if unsupported else [False,["https://localhost"]]),result
    cli("tab-select",tab)
    print("Cookie expiry, URL selection, HttpOnly, exact deletion and partition boundaries passed.")


def check_http_auth(cli, tab):
    """Use two distinct browser origins and fresh, private context stores."""
    auth = cli("run-code", """async page=>{
        const one=page.url().split("/first")[0]
        const two=one.replace("127.0.0.1","localhost")
        const credentials=[
            {origin:one,username:"local",password:"one"},
            {origin:two,username:"other",password:"two"},
            {origin:two,username:"unused",password:"wrong"}
        ]
        const ctx=await browser.newContext({httpCredentials:credentials})
        const p=await ctx.newPage()
        p.setDefaultNavigationTimeout(10000)
        const statuses=[]
        for (const url of [one,two]) {
            const response=await p.goto(url+"/protected")
            statuses.push(response.status(),await p.title())
            statuses.push((await ctx.request.get(url+"/protected")).status())
        }
        await ctx.close()
        const sibling=await browser.newContext()
        const before=await sibling.request.get(one+"/protected")
        statuses.push(before.status())
        const q=await sibling.newPage()
        let bad=false
        try { await sibling.setHTTPCredentials({...credentials[0],origin:12}) } catch { bad=true }
        if (!bad) throw Error("invalid origin accepted")
        await sibling.setHTTPCredentials({...credentials[0],origin:one.toUpperCase()})
        statuses.push((await q.goto(one+"/protected")).status())
        statuses.push((await sibling.request.get(two+"/protected")).status())
        await sibling.setHTTPCredentials(null)
        statuses.push((await sibling.request.get(one+"/protected")).status())
        await sibling.close()
        const api=await request.newContext({httpCredentials:credentials})
        statuses.push((await api.get(one+"/protected")).status())
        statuses.push((await api.get(two+"/protected")).status())
        await api.dispose()
        return statuses
    }""")["result"]
    assert auth == [200,"local",200,200,"other",200,401,200,401,401,200,200], auth
    cli("tab-select",tab)
    print("Origin-scoped HTTP credentials, first match, context isolation and replacement passed.")


def check_network_idle(cli):
    """The quiet interval starts after the last response, including in a child."""
    times = cli("run-code", """async page=>{
        const elapsed=()=>page.evaluate(()=>window.done?performance.now()-window.done:-1)
        await page.goto("/idle-parent",{waitUntil:"networkidle",timeout:12000})
        const first=await elapsed()
        const request=page.waitForRequest("**/idle-delay",{timeout:5000})
        await page.evaluate(()=>{
            window.done=0
            fetch("/idle-delay").then(()=>window.done=performance.now())
        })
        await request
        // The first idle milestone survives new traffic. An explicit
        // fresh wait still follows the outstanding request to completion.
        await page.waitForLoadState("networkidle",{timeout:350})
        await page.waitForNetworkIdle({timeout:7000})
        const second=await elapsed()
        // document.open() can reuse the previous loader. Its readyState
        // may already say complete while this image still blocks load.
        // Page-world overrides must not intercept the automation write.
        await page.evaluate(()=>{document.open=()=>{throw Error("main world")}})
        await page.setContent('<img src="/api-slow">',{waitUntil:"domcontentloaded"})
        await page.waitForLoadState("load")
        if(!await page.evaluate(()=>document.images[0].complete))throw Error("load returned before image")
        await page.evaluate(()=>{history.pushState(1,"",location.href);history.pushState(2,"",location.href)})
        await page.goBack({timeout:2500})
        if(await page.evaluate(()=>history.state)!==1)throw Error("wrong history entry")
        await page.goto("/first")
        return [first,second]
    }""")["result"]
    assert all(ms >= 420 for ms in times), times
    print("Navigation and load waits track child and outstanding requests through a quiet interval.")


def check_network(cli, origin, tab):
    """Run identical requests and interception cases in each native engine."""
    cursor = cli("event-cursor")["result"]
    cli("eval", "console.log('cursor-check')")
    for _ in range(2):
        event = cli("wait-for-event", "console", f"--after={cursor}", "--timeout=600")["result"]
        assert event["data"]["text"] == "cursor-check"
    posts = len(Page.posts)
    events = cli("run-code", """async page=>{
        const log=[]
        page.once("console",m=>log.push([m.type(),m.text()]))
        await page.evaluate(()=>{console.log("first");console.log("second")})
        const output=await Promise.all([
            page.waitForRequest("**/echo",{timeout:2500}),
            page.waitForResponse(r=>r.url().endsWith("/echo") && r.status()===201,{timeout:2500}),
            page.evaluate(async()=>{await fetch('/echo',{method:'POST',body:'{"n":21}'})})
        ])
        const [req,res]=output
        const response=await page.goto("/first")
        return [log,req.method(),req.postDataJSON().n,req===res.request(),res.ok(),
          await res.headerValue("X-Reply"),(await res.json()).n,response.status(),page.url()]
    }""")["result"]
    assert events == [[["log","first"]],"POST",21,True,True,"accepted",21,200,origin+"/first"], events
    assert Page.posts[posts:] == ["/echo"], Page.posts[posts:]
    print("Event cursors, listener lifetime, concurrent waits and HTTP objects passed.")
    callbacks = cli("run-code", """async page=>{
        page.setDefaultTimeout(10000)
        await page.evaluate(()=>{document.querySelector("button").onclick=()=>window.open("/child","_blank")})
        const opened=page.waitForEvent("popup")
        await page.getByRole("button").click()
        const child=await opened
        await child.waitForURL("**/child")
        const correct=await child.opener()===page
        const title=await child.title()
        const closed=child.waitForEvent("close",{timeout:5000})
        await child.close()
        const same=await closed===child
        await page.evaluate(()=>{document.querySelector("button").onclick=()=>window.answer=prompt("Question")})
        page.once("dialog",async dialog=>{await dialog.accept(dialog.message()+"!")})
        await page.getByRole("button").click()
        const answer=await page.evaluate(()=>window.answer)
        const pending=page.waitForEvent("download")
        await page.evaluate(()=>{const a=document.createElement("a");a.href="/bytes";a.download="one.dat";a.click()})
        const dl=await pending
        const saved=[dl.suggestedFilename(),await dl.failure()]
        await dl.delete()
        return [correct,title,same,answer,saved]
    }""")["result"]
    assert callbacks == [True,"Local only",True,"Question!",["one.dat",None]], callbacks
    print("Popup, close, prompt and download handlers passed.")
    dynamic = cli("run-code", """async page=>{
        page.setDefaultTimeout(3000)
        let seen=0
        await page.route("**/dynamic",async (route,req)=>{
            seen++
            await route.fulfill({status:202,json:{method:req.method(),body:req.postData(),seen}})
        })
        await page.route(/dynamic$/,route=>route.fallback(),{times:1})
        const post=await page.evaluate(async()=>{
            const r=await fetch("/dynamic",{method:"POST",body:"abc"});return [r.status,await r.json()]
        })
        await page.route("**/headers",async route=>{
            await route.continue()
            let denied=false
            try {await route.abort()} catch {denied=true}
            if(!denied)throw Error("duplicate answer accepted")
        })
        await page.route("**/headers",route=>route.fallback({headers:{"X-Run":"yes"}}))
        const headers=await page.evaluate(()=>fetch("/headers").then(r=>r.json()))
        await page.route("**/no-connection",route=>route.abort("connectionrefused"))
        const blocked=await page.evaluate(()=>fetch("/no-connection").then(()=>false,()=>true))
        await page.route("**/page-mock",route=>route.fulfill({contentType:"text/html",body:"<title>Routed</title>"}))
        const response=await page.goto("/page-mock")
        const title=await page.title()
        await page.unrouteAll()
        await page.goto("/first")
        return [post,seen,headers["X-Run"],blocked,response.status(),title]
    }""")["result"]
    assert dynamic == [[202,{"method":"POST","body":"abc","seen":1}],1,"yes",True,200,"Routed"], dynamic
    assert all(path not in Page.visits for path in ["/dynamic", "/no-connection", "/page-mock"])
    err=cli("run-code", """async page=>{
        page.setDefaultTimeout(2500)
        await page.route("**/interrupted",()=>{throw new Error("cancel route")})
        await page.evaluate(()=>fetch("/interrupted"))
    }""",fail=True)
    assert "cancel route" in err["error"],err
    assert cli("route-list")["result"]==[]
    assert cli("eval","fetch('/interrupted').then(r=>r.status)")["result"]==200
    print("Dynamic fulfill, fallback, request edits, abort and callback cleanup passed.")
    binary = cli("run-code", r"""async page=>{
        const request=page.waitForRequest("**/echo",{timeout:3000})
        await page.evaluate(async()=>{
            await fetch("/echo",{method:"POST",body:new Uint8Array([0,255,12,200])})
        })
        return Array.from((await request).postDataBuffer())
    }""")["result"]
    assert binary == [0,255,12,200], binary
    check_socket_events(cli)
    check_network_idle(cli)
    check_http_auth(cli, tab)


def check_socket_events(cli):
    """One socket object follows text, binary and close events."""
    sockets=cli("run-code",r"""async page=>{
        const url=page.url().replace("http:","ws:").replace(/\/[^/]*$/,"/echo")
        const seen=[]
        let same
        page.once("websocket",ws=>{
            same=ws
            ws.on("framesent",frame=>seen.push(typeof frame.payload==="string"?frame.payload:Array.from(frame.payload)))
            ws.on("framereceived",frame=>seen.push(typeof frame.payload==="string"?frame.payload:Array.from(frame.payload)))
            ws.once("close",s=>seen.push(s===ws))
        })
        const opened=page.waitForWebSocket({timeout:3000})
        await page.evaluate(url=>new Promise((done,fail)=>{
            const socket=window.socket=new WebSocket(url,["echo"])
            socket.binaryType="arraybuffer"
            socket.onerror=fail
            socket.onopen=()=>done(true)
        }),url)
        const socket=await opened
        if(socket!==same||socket.url()!==url || socket.isClosed())throw Error("wrong socket")
        const send=page=>page.evaluate(()=>new Promise(done=>{
            socket.onmessage=e=>done(e.data)
            socket.send("hi")
        }))
        const receipt=socket.waitForFrameReceived({timeout:2500,predicate:frame=>frame.payload==="hi"})
        await send(page)
        if((await receipt).payload!=="hi")throw Error("wrong payload")
        await page.evaluate(()=>new Promise(done=>{
            socket.onmessage=e=>done(e.data.byteLength)
            socket.send(new Uint8Array([0,255,4]))
        }))
        const closed=socket.waitForEvent("close",{timeout:3000})
        await page.evaluate(()=>new Promise(done=>{
            socket.onclose=()=>done(true)
            socket.close(1000,"end")
        }))
        if((await closed)!==socket||!socket.isClosed())throw Error("lost close")
        return seen
    }""")["result"]
    assert sockets==["hi","hi",[0,255,4],[0,255,4],True],sockets
    print("WebSocket identity, text, binary frames and close passed.")


def check_keyboard(cli):
    """Compare physical codes, literal characters and the actual form value."""
    observed=cli("run-code",r"""async page=>{
        await page.evaluate(()=>{
            const box=document.createElement("textarea")
            document.body.appendChild(box)
            box.focus()
            window.events=[]
            for(const type of ["keydown","keyup"])box.addEventListener(type,e=>{
                if(e.key!=="Shift")events.push([type,e.key,e.code,e.location,e.shiftKey])
            })
        })
        for(const key of ["Shift+1","Shift+Digit1","Shift+Minus","Shift+Numpad1",
                           "Shift+NumpadDecimal","NumpadSubtract","\r","MediaTrackNext"]){
            await page.keyboard.press(key)
        }
        await page.keyboard.type("文")
        const result=await page.evaluate(()=>[document.querySelector("textarea").value,events])
        await page.goto("/first")
        return result
    }""")["result"]
    keys=[("1","Digit1",0,True),("!","Digit1",0,True),("_","Minus",0,True),
          ("1","Numpad1",3,True),(".","NumpadDecimal",3,True),
          ("-","NumpadSubtract",3,False),("Enter","Enter",0,False),
          ("MediaTrackNext","MediaTrackNext",0,False)]
    assert observed==["1!_1.-\n文",[[edge,*key] for key in keys for edge in ("keydown","keyup")]],observed


def check_targeted_input(cli):
    """Start with a cross-origin child that has received no earlier gestures."""
    focus = cli("run-code", r"""async page=>{
        await page.goto("/recorder")
        const parent=page.getByLabel("Message")
        const child=page.frameLocator("iframe").getByLabel("Message")
        if(await parent.fill("parent")!==undefined)throw Error("fill returned a receipt")
        await child.fill("child")
        await child.pressSequentially("123")
        const result=[await parent.inputValue(),await child.inputValue()]
        await page.evaluate(()=>{
            const field=document.querySelector("#secret")
            field.onfocus=()=>document.querySelector("input").focus()
        })
        const field=page.locator("#secret")
        for(const send of [()=>field.fill("hidden"),()=>field.pressSequentially("hidden")]){
            try{await send();result.push(false)}
            catch(e){result.push(e.message.includes("retain focus"))}
        }
        result.push(await parent.inputValue(),await field.inputValue())
        // Select the paragraph while its editing host owns focus.
        // A failed check on an ordinary button must never activate it.
        await page.setContent('<button onclick="this.textContent=1">0</button><input type=number value=6><iframe srcdoc="<body contenteditable><p>old</p><div>keep</div></body>"></iframe>')
        const editor=page.frameLocator("iframe")
        await editor.locator("p").fill("new")
        for(const act of [()=>page.check("button"),()=>page.fill("input","not numeric")]){
            try{await act();result.push(false)}catch{result.push(true)}
        }
        result.push(await editor.locator("body").textContent(),await page.innerText("button"),await page.inputValue("input"))
        // A satisfied check and an impossible radio change must both
        // leave page listeners alone. Scrolling preserves visible content.
        await page.setContent('<div style="overflow:auto;height:250px"><input type=radio checked onclick="this.value=1" value=0><input type=checkbox hidden checked disabled><p style="height:800px"></p><button>End</button></div>')
        await page.check("input[type=checkbox]",{timeout:1000})
        const radio=page.locator("input[type=radio]")
        try{await radio.uncheck();result.push(false)}catch(e){result.push(e.message.includes("Cannot uncheck radio button"))}
        await radio.scrollIntoViewIfNeeded()
        result.push(await radio.inputValue(),await page.locator("div").evaluate(node=>node.scrollTop))
        await page.locator("button").scrollIntoViewIfNeeded()
        result.push(await page.locator("div").evaluate(node=>node.scrollTop>0))
        await page.goto("/first")
        return result
    }""")["result"]
    assert focus==["parent","child123",True,True,"parent","",True,True,"newkeep","0","6",True,"0",0,True],focus
    check_keyboard(cli)
    # Read the synchronous URL before any extra wait or protocol call.
    urls = cli("run-code", r"""async page=>{
        const result=[]
        for(const kind of ["click","press"]){
            await page.setContent('<form action="/form-result"><input name="kind" value="'+kind+'"><button>Submit</button></form>')
            if(kind==="click"){
                if(await page.locator("button").click({timeout:0})!==undefined)throw Error("click returned a receipt")
            }
            else await Promise.all([page.waitForURL("**/form-result?kind=press",{timeout:0}),page.locator("input").press("Enter")])
            result.push(new URL(page.url()).search)
            await page.waitForLoadState()
        }
        await page.goto("/first")
        return result
    }""")["result"]
    assert urls==["?kind=click","?kind=press"],urls
    # Inspect the actual press and release inside the two documents.
    # Coordinates from a parent cannot be reused inside an offset iframe.
    dragged = cli("run-code", r"""async page=>{
        const p=await page.context().newPage()
        try{
            await p.setContent('<div id="item" style="height:50px">item</div><iframe srcdoc="<div id=zone style=height:60px>zone</div>"></iframe>')
            await p.evaluate(()=>{
                window.hits=[]
                for(const w of [window,frames[0]])for(const name of ["mousedown","mouseup"])
                    w.document.addEventListener(name,e=>hits.push([name,e.target.id,e.offsetX,e.offsetY]))
            })
            const item=p.locator("#item"), zone=p.frameLocator("iframe").locator("#zone")
            await item.dragTo(zone,{steps:1,sourcePosition:{x:12,y:13},targetPosition:{x:35,y:21}})
            await p.evaluate(()=>document.querySelector("iframe").style.pointerEvents="none")
            let blocked=false
            try{await item.dragTo(zone,{trial:true,timeout:800})}catch{blocked=true}
            return [blocked,await p.evaluate(()=>hits)]
        }finally{await p.close();await page.bringToFront()}
    }""")["result"]
    assert dragged == [True,[["mousedown","item",12,13],["mouseup","zone",35,21]]],dragged
    print("Verified cross-origin input, drag coordinates, keyboard and focus redirection.")


def check_inspector(cli, root, tab):
    """Exercise stable native identities on a local origin with an empty PATH."""
    assert cli("eval", "[innerWidth,innerHeight]")["result"] == [877, 533]
    snapshot = cli("snapshot", "--boxes")["result"]
    button = next(n for n in snapshot["nodes"] if n["role"] == "button")
    assert button["name"] == "Submit" and button["box"][2] > 10, button
    # A WebKit button click need not focus the element. Observe the
    # browser event on the target instead of relying on focus policy.
    cli("eval", "document.querySelector('button').onclick=e=>document.title=e.isTrusted?'trusted':'script';true")
    cli("click", button["ref"])
    assert cli("title")["result"] == "trusted"
    assert cli("snapshot", "button")["result"]["nodes"][0]["ref"] == button["ref"]
    answer = cli("run-code", r"""async page=>{
        const button=page.getByRole("button")
        const handle=await button.elementHandle()
        const object=await page.evaluateHandle(()=>({x:7,sub:{y:2}}))
        const props=await object.getProperties()
        const number=await props.get("x").jsonValue()
        await page.evaluate(()=>document.querySelector("button").outerHTML="<button>Submit</button>")
        const old=await handle.evaluate(el=>el.isConnected)
        let rejected=false
        try{await handle.click({timeout:200})}catch(e){rejected=true}
        await handle.dispose()
        await object.dispose()
        return [await button.evaluate(node=>node.textContent),number,old,rejected]
    }""")["result"]
    assert answer == ["Submit", 7, False, True], answer
    cli("click", button["ref"], "--timeout=150", fail=True)
    cli("click", "button")
    cli("goto", "/recorder")
    frame = cli("run-code", r"""async page=>{
        const frame=page.frameLocator("iframe")
        await frame.getByRole("button").evaluate(node=>{node.onclick=e=>node.textContent=String(e.isTrusted)})
        await frame.getByRole("button").click()
        return await frame.getByRole("button").evaluate(n=>n.textContent)
    }""")["result"]
    assert frame == "true", frame
    cli("go-back")
    assert cli("url")["result"].endswith("/first")
    check_file_events(cli, root, tab)
    print("Inspector snapshots, handles, cross-origin frame input and navigation passed.")


def check_string_evaluation(cli):
    """Script text can contain statements and a source URL but no expression."""
    r=cli("run-code",r"""async page=>{
        const rows=[await page.evaluate("var number=20; number + 5"),await page.evaluate("number * 2"),
            await page.evaluate("Promise.resolve([1,'a',true])"),await page.evaluate("//# sourceURL=demo.js")===undefined]
        const obj=await page.evaluateHandle("({value: 42})")
        rows.push(await obj.evaluate(item=>item.value))
        await obj.dispose()
        return rows
    }""")["result"]
    assert r==[25,40,[1,"a",True],True,42],r
    print("String script completion values, globals, promise, no-op and object handles passed.")


def check_initial_viewport(cli):
    """The first inline script must see the context size, even on a cold window."""
    sizes=cli("run-code",r"""async page=>{
        const rows=[]
        for(let i=0;i<6;i++){
            const width=649+i
            const ctx=await browser.newContext({viewport:{width,height:493}})
            await ctx.addInitScript(()=>window.startView=innerWidth)
            const next=ctx.waitForEvent("page",{timeout:3000})
            const child=await ctx.newPage("/isolated")
            await next
            rows.push([width,child.viewportSize().width,...await child.evaluate(()=>[window.startView,window.first[0],innerWidth])])
            await ctx.close()
        }
        await page.bringToFront()
        return rows
    }""")["result"]
    assert sizes==[[width]*5 for width in range(649,655)],sizes
    print("Initial Firefox viewport before context scripts and document scripts passed.")


def check_init_scripts(cli):
    """Keep context scripts and callbacks separate from page registrations."""
    inheritance = cli("run-code", """async page=>{
        await page.title()
        const ctx=await browser.newContext({viewport:{width:657,height:499},extraHTTPHeaders:{"X-A":"original"}})
        const init=await ctx.addInitScript(name=>{window.seed=name;window.seedCount=(window.seedCount??0)+1},"early")
        await ctx.setExtraHTTPHeaders({"X-A":"ctx","X-B":"shared"})
        if(ctx.pages().length!==0)throw Error("unexpected placeholder tab")
        const created=ctx.waitForEvent("page",{timeout:3000})
        const p=await ctx.newPage("/isolated")
        if((await created)!==p)throw Error("unexpected page created")
        await p.setExtraHTTPHeaders({"x-a":"local"})
        await ctx.setExtraHTTPHeaders({"X-A":"changed","X-B":"shared"})
        const fetchHeaders=async p=>p.evaluate(async()=>{
            const headers=await (await fetch("/headers")).json()
            return Object.fromEntries(Object.entries(headers).map(([k,v])=>[k.toLowerCase(),v]))
        })
        const a=await fetchHeaders(p)
        const b=await ctx.newPage("/again")
        const c=await fetchHeaders(b)
        const opened=p.waitForEvent("popup",{timeout:3000})
        await p.evaluate(()=>{window.open("/popup")})
        const child=await opened
        await child.waitForURL("**/popup",{timeout:3000})
        await child.waitForLoadState()
        const d=await fetchHeaders(child)
        const read=p=>p.evaluate(()=>[window.first[0],window.early])
        const r=[a["x-a"],a["x-b"],c["x-a"],d["x-a"],await read(p),await read(b),await read(child),await read(page)]
        if((await child.evaluate(()=>window.seedCount))!==1)throw Error("popup init ran twice")
        const local=await p.addInitScript(()=>window.localSeed="only here")
        const address=new URL(p.url())
        address.hostname="localhost"
        await p.evaluate(src=>new Promise(done=>{
            const f=document.createElement("iframe")
            f.name="nested"
            f.onload=()=>done(true)
            f.src=src
            document.body.append(f)
        }),address.href)
        const nested=p.frame("nested")
        const seeds=target=>target.evaluate(()=>[window.early,window.localSeed??null])
        r.push(await seeds(nested))
        await init.dispose()
        await init.dispose()
        r.push(await seeds(nested))
        await nested.goto(address.origin+"/second")
        r.push(await seeds(nested))
        await b.reload()
        await child.reload()
        r.push(await seeds(b),await seeds(child))
        await local.dispose()
        await p.reload()
        r.push(await seeds(p),await seeds(await ctx.newPage("/after")))
        await ctx.close()
        await page.bringToFront()
        return r
    }""")["result"]
    assert inheritance==["local","shared","changed","changed",[657,"early"],[657,"early"],[657,"early"],[877,None],
                         ["early","only here"],["early","only here"],[None,"only here"]]+[[None,None]]*4,inheritance
    print("Context overrides, first document scripts, popup inheritance and disposal passed.")
    bindings=cli("run-code","""async page=>{
        const seed=30
        const ctx=await browser.newContext()
        const got=[]
        const wide=await ctx.exposeBinding("who",async({context,page,frame},item)=>{
            got.push([context===ctx,page===frame.page(),frame.name(),item,await frame.title()])
            return seed+item
        })
        const p=await ctx.newPage(page.url())
        const local=await p.exposeFunction("plus",(a,b)=>a+b)
        const ret=[await p.evaluate(()=>Promise.all([window.plus(4,5),window.who(1),window.who(2)]))]
        let clash=false
        try{await ctx.exposeFunction("plus",()=>1)}catch{clash=true}
        ret.push(clash)
        await p.reload()
        ret.push(await p.evaluate(()=>window.plus("a","b")))
        const addr=new URL(page.url())
        addr.hostname="localhost"
        await p.evaluate(src=>new Promise(resolve=>{
           const f=document.createElement("iframe")
           f.name="child"
           f.onload=()=>resolve(true)
           f.src=src
           document.body.append(f)
        }),addr.href)
        const f=p.frame("child")
        ret.push(await f.evaluate(()=>window.who(4)),await f.evaluate(()=>window.plus(5,6)))
        const sibling=await ctx.newPage(page.url())
        ret.push(await sibling.evaluate(async()=>[await window.who(7),typeof window.plus]))
        const echo=await p.exposeFunction("echo",v=>v)
        const echoed=await p.evaluate(async()=>{
            const a={}
            a.object=a
            const r=await window.echo([a,NaN,new Date(0),new Uint8Array([7,9]),12n])
            return [r[0]===r[0].object,Number.isNaN(r[1]),r[2].getTime(),r[3][1],String(r[4])]
        })
        await echo.dispose()
        ret.push(echoed)
        const fail=await p.exposeFunction("throws",()=>{throw Error("example error")})
        ret.push(await p.evaluate(()=>window.throws().catch(e=>e.message)))
        await fail.dispose()
        await wide.dispose()
        await local.dispose()
        ret.push(await f.evaluate(()=>[typeof window.plus,typeof window.who]),await sibling.evaluate(()=>typeof window.who))
        await ctx.close()
        await page.bringToFront()
        for(let i=0;i<48;i++)await page.exposeFunction("hostFn"+i,()=>i)
        ret.push(await page.evaluate(()=>window.hostFn47()))
        return [ret,got]
    }""")["result"]
    ret,got=bindings
    assert ret==[[9,31,32],True,"ab",34,11,[37,"undefined"],[True,True,0,9,"12"],
                "example error",["undefined","undefined"],"undefined",47],ret
    assert sorted(got,key=lambda row:row[3])==[
        [True,True,name,n,"Local only"] for name,n in [("",1),("",2),("child",4),("",7)]
    ],got
    leftover=cli("run-code","""async page=>{
        const count=()=>page.evaluate(()=>Object.getOwnPropertyNames(window).filter(n=>n.startsWith("hostFn")).length)
        const now=await count()
        await page.reload()
        return [now,await count()]
    }""")["result"]
    assert leftover==[0,0],leftover
    print("Bindings, typed values, source frames, rejection and script cleanup passed.")
    check_evaluation_callbacks(cli)


def check_evaluation_callbacks(cli):
    """Functions are opt-in and local to a document or an init registration."""
    values=cli("run-code","""async original=>{
        const page=await original.context().newPage(original.url())
        await page.bringToFront()
        const options={exposeFunctions:true}
        let count=0
        const sum=n=>n+(++count)
        const result=[]
        let rejected=false
        try{await page.evaluate(fn=>fn(3),sum)}catch{rejected=true}
        result.push(rejected)
        const data=new Int16Array([-8,2048,33,4]).subarray(1,3)
        const types=await page.evaluate(async({fn,data,buf})=>{
            if(!(data instanceof Int16Array) || data.length!==2 || !(buf instanceof ArrayBuffer))throw Error("lost input type")
            return [await fn(data[0]),data,new BigInt64Array([-12n]),new Float32Array([3.5]),new Uint8ClampedArray([260]),buf]
        },{fn:sum,data,buf:new Uint8Array([2,4]).buffer},options)
        result.push(types[0],types[1] instanceof Int16Array && types[1][1],
            types[2] instanceof BigInt64Array && String(types[2][0]),types[3] instanceof Float32Array && types[3][0],
            types[4] instanceof Uint8ClampedArray && types[4][0],types[5] instanceof ArrayBuffer && new Uint8Array(types[5])[1])
        const handle=await page.evaluateHandle(fn=>({fn}),sum,options)
        result.push(await handle.evaluate((obj,n)=>obj.fn(n),4))
        const answer=await handle.evaluateHandle(async(obj,fn)=>fn(await obj.fn(7)),sum,options)
        result.push(await answer.jsonValue())
        await handle.dispose()
        await answer.dispose()
        const titles=await page.locator("body").evaluate((node,fn)=>fn(node.tagName),async tag=>[tag,await page.title()],options)
        result.push(titles)
        const cross=new URL(page.url())
        cross.hostname="localhost"
        await page.evaluate(url=>new Promise(resolve=>{
            const f=document.createElement("iframe")
            f.name="sub"
            f.onload=()=>resolve(true)
            f.src=url
            document.body.append(f)
        }),cross.href)
        result.push(await page.frame("sub").evaluate(fn=>fn(1),sum,options))
        result.push(await page.evaluate(fn=>fn().catch(e=>e.message),()=>{throw Error("callback failed")},options))
        await page.reload()
        result.push(await page.evaluate(()=>typeof window.__playwright__binding__controller__))
        result.push(await page.evaluate(fn=>fn(1),sum,options))
        const graph={n:43n,fn:sum}
        Object.defineProperty(graph,"self",{enumerable:true,get:()=>graph})
        const init=await page.context().addInitScript(a=>{
            window.graph=[a.self===a,String(a.n)]
            window.invoke=a.fn
        },graph,options)
        await page.reload()
        result.push(await page.evaluate(async()=>[window.graph,await window.invoke(1)]))
        await init.dispose()
        await page.reload()
        result.push(await page.evaluate(()=>typeof window.invoke))
        await page.addInitScript(fn=>{window.transient=fn},sum,options)
        await page.addInitScript(v=>{window.persistent=String(v)},77n)
        return result
    }""")["result"]
    assert values==[True,2049,33,"-12",3.5,255,4,6,14,["BODY","Local only"],6,"callback failed",
                    "undefined",7,[[True,"43"],8],"undefined"],values
    after=cli("run-code","""async page=>{
        await page.reload()
        const result=await page.evaluate(()=>[typeof window.transient,window.persistent,typeof window.__playwright__binding__controller__])
        await page.close()
        return result
    }""")["result"]
    assert after==["undefined","77","undefined"],after
    print("Evaluation callbacks, typed arrays, graph arguments and document/run cleanup passed.")


def check_socket_routes(cli):
    """Check delivery and cleanup after navigating intercepted pages."""
    start=len(Page.visits)
    routed=cli("run-code",r"""async page=>{
        const ctx=await browser.newContext({baseURL:page.url()})
        const calls=[]
        const base=new URL(page.url())
        base.protocol="ws:"
        const prefix=base.origin
        const wide=await ctx.routeWebSocket("**/echo-mock",ws=>{
            calls.push([ws.url().endsWith("/echo-mock"),ws.protocols()])
            ws.onMessage(data=>ws.send(typeof data==="string"?"context:"+data:new Uint8Array([data[1],data[0]])))
            ws.onClose((code,reason)=>calls.push([code,reason]))
        })
        const p=await ctx.newPage(page.url())
        const sibling=await ctx.newPage(page.url())
        const exchange=(page,path,binary=false)=>page.evaluate(({url,binary})=>new Promise((resolve,reject)=>{
            const socket=new WebSocket(url,["echo","text"])
            socket.binaryType="arraybuffer"
            socket.onopen=()=>socket.send(binary?new Uint8Array([4,7]):"hello")
            socket.onerror=()=>reject(new Error("Socket error "+url))
            socket.onmessage=e=>{
                const result=typeof e.data==="string"?e.data:Array.from(new Uint8Array(e.data))
                socket.onclose=()=>resolve(result)
                socket.close(3012,"done")
            }
        }),{url:prefix+path,binary})
        const local=await p.routeWebSocket(/echo-mock$/,ws=>ws.onMessage(data=>ws.send("local:"+data)))
        const r=[await exchange(p,"/echo-mock"),await exchange(sibling,"/echo-mock",true)]
        const concurrent=await Promise.all(Array.from({length:4},()=>exchange(p,"/echo-mock")))
        if(concurrent.some(value=>value!=="local:hello"))throw Error("socket identity changed")
        await local.dispose()
        r.push(await exchange(p,"/echo-mock"))
        const connected=await p.routeWebSocket(u=>u.pathname==="/echo-server",ws=>{
            const server=ws.connectToServer()
            ws.onMessage(data=>server.send("out:"+data))
            server.onMessage(data=>ws.send("in:"+data))
        })
        r.push(await exchange(p,"/echo-server"),await exchange(p,"/echo-unmatched"))
        await p.reload()
        r.push(await exchange(p,"/echo-server"))
        await connected.dispose()
        let saved
        const late=await p.routeWebSocket("/echo-late",ws=>{saved=ws})
        await p.evaluate(url=>new Promise(resolve=>{
            const socket=window.live=new WebSocket(url)
            window.received=[]
            socket.onmessage=e=>window.received.push(e.data)
            socket.onopen=()=>resolve(true)
        }),prefix+"/echo-late")
        await saved.send("hi")
        await saved.onMessage(value=>saved.send("late:"+value))
        await saved.onClose(()=>calls.push("navigated"))
        r.push(await p.evaluate(()=>new Promise(done=>{
            live.addEventListener("message",()=>done(window.received))
            live.send("later")
        })))
        await p.reload()
        await late.dispose()
        await wide.dispose()
        r.push(await p.evaluate(()=>!globalThis[Symbol.for("CyberHand.WebSocket")]))
        await ctx.close()
        await page.bringToFront()
        return [r,calls]
    }""")["result"]
    values,calls=routed
    assert values==["local:hello",[7,4],"context:hello","in:out:hello","hello","in:out:hello",["hi","late:later"],True],values
    assert calls==[[True,["echo","text"]],[3012,"done"]]*2+["navigated"],calls
    assert [path for path in Page.visits[start:] if path.startswith("/echo-")]==["/echo-server","/echo-unmatched","/echo-server"]
    print("Page and context WebSocket mocks, forwarding, rewrites and lifecycle passed.")
    rules=cli("run-code", """async page=>{
        const ctx=await browser.newContext({baseURL:page.url()})
        let count=0
        const rule=r=>r.fulfill({contentType:"text/html",body:"<title>context-"+(++count)+"</title>"})
        await ctx.route("**/scope",rule,{times:2})
        const a=await ctx.newPage("/scope")
        const titles=[await a.title()]
        await a.route("**/scope",r=>r.fulfill({contentType:"text/html",body:"<title>page</title>"}))
        await a.goto("/scope")
        titles.push(await a.title())
        await a.unrouteAll()
        const b=await ctx.newPage("/scope")
        titles.push(await b.title())
        await a.goto("/scope")
        titles.push(await a.title())
        await ctx.route("**/scope",rule)
        await b.route("**/scope",r=>r.fallback())
        await b.goto("/scope")
        titles.push(await b.title())
        await ctx.unroute("**/scope",rule)
        await b.goto("/scope")
        titles.push(await b.title())
        await ctx.close()
        await page.bringToFront()
        return titles
    }""")["result"]
    assert rules==["context-1","page","context-2","Local only","context-3","Local only"],rules
    print("Shared context rule limits, precedence, cross-scope fallback and unroute passed.")


def check_recording(cli, root, tab, origin):
    """Record only trusted edits from this tab and this registration."""
    cli("goto","/recorder")
    cli("recording-start")
    cli("recording-start",fail=True)
    cli("run-code", r"""async page=>{
        await page.getByLabel("Message").pressSequentially("Snow — 42")
        await page.getByRole("button").click()
        await page.evaluate(()=>document.querySelector("button").click())
        await page.locator("#secret").fill("hidden-password")
        await page.locator("#box").check()
        await page.locator("#choice").press("ArrowDown")
        await page.locator("#choice").press("Enter")
        await page.frameLocator("iframe").getByLabel("Message").fill("child input")
        const other=await page.context().newPage("/separate")
        await other.getByLabel("Message").fill("separate input")
        await other.close()
        await page.bringToFront()
    }""")
    preview=cli("recording-read")["result"]
    assert preview["inputs"]==["secret1"] and preview["actions"]==7,preview
    assert "hidden-password" not in preview["code"] and "separate input" not in preview["code"]
    saved=cli("recording-stop","recorded.js")["result"]
    assert not saved["truncated"] and saved["inputs"]==preview["inputs"]
    assert (root/"recorded.js").read_text(encoding="utf-8")==preview["code"]
    cli("recording-read",fail=True)
    cli("tab-new","/clean","--isolated-context=replay")
    cli("run-code","--filename=recorded.js",fail=True)
    assert cli("url")["result"]==origin+"/clean"
    (root/"params.json").write_text('{"secret1":"replacement"}',encoding="utf-8")
    cli("run-code","--filename=recorded.js","--arg-file=params.json")
    replay=cli("run-code", """async page=>[
        await page.getByLabel("Message").inputValue(),await page.evaluate(()=>window.count),
        await page.locator("#secret").inputValue(),await page.locator("#box").isChecked(),
        await page.locator("#choice").inputValue(),await page.frameLocator("iframe").getByLabel("Message").inputValue()
    ]""")["result"]
    assert replay==["Snow — 42",1,"replacement",True,"B","child input"],replay
    cli("context-close","replay")
    cli("tab-select",tab)
    cli("run-code",'async page=>{await page.recording.start();throw new Error("interrupted")}',fail=True)
    cli("recording-read",fail=True)
    cli("goto","/first")
    cycle=cli("run-code",r"""async page=>{
        const results=[]
        for(let i=0;i<6;i++){
            await page.recording.start()
            if(i%3===0)await page.goto("/recorder")
            const child=page.frameLocator("iframe").getByLabel("Message")
            const parent=page.getByLabel("Message")
            const exposed=await page.evaluate(()=>{
                const input=document.querySelector("input")
                input.value="forged"
                input.dispatchEvent(new Event("input",{bubbles:true}))
                document.querySelector("button").dispatchEvent(new MouseEvent("click",{bubbles:true,detail:1}))
                return Object.getOwnPropertyNames(window).some(n=>n.startsWith("__ch_record_"))
            })
            await parent.fill("main"+i)
            await child.fill("child"+i)
            const stop=await page.recording.stop()
            results.push([exposed,stop])
        }
        return results
    }""")["result"]
    for i,(exposed,saved) in enumerate(cycle):
        assert not exposed and not saved["truncated"],saved
        assert saved["actions"]==(4 if i%3==0 else 3),saved
        lines=saved["code"].splitlines()
        assert lines[-3].endswith(f'.fill("main{i}")'),saved
        assert "frameLocator" in lines[-2] and lines[-2].endswith(f'.fill("child{i}")'),saved
        assert "forged" not in saved["code"] and ".click()" not in saved["code"],saved
    cli("goto","/first")
    print("Recorded trusted actions replayed in a fresh context with substituted secrets.")


def check_permissions(cli):
    """Grant by origin before creating pages and clear without exposing a real position."""
    geo=cli("run-code",r"""async page=>{
        const addr=new URL(page.url())
        const origin=addr.origin
        const ctx=await browser.newContext({geolocation:{latitude:11.25,longitude:20,accuracy:25}})
        const r=[]
        await ctx.grantPermissions(["geolocation"],{origin:origin+"/nested?q=1"})
        await ctx.grantPermissions(["notifications"],{origin})
        try{await ctx.grantPermissions(["unavailable"],{origin})}catch(e){r.push(e.message.includes("unknown"))}
        const reject=async fn=>{try{await fn()}catch{return}throw Error("Invalid option accepted")}
        await reject(()=>ctx.grantPermissions(["notifications"],{origin:"data:text/plain,x"}))
        await reject(()=>ctx.setGeolocation({latitude:91,longitude:0}))
        await reject(()=>ctx.setGeolocation({latitude:10,longitude:0,accuracy:-1}))
        r.push(ctx.pages().length)
        const query=p=>p.evaluate(async()=>{
            const result=[]
            for(const name of ["geolocation","notifications"]){
                try{result.push((await navigator.permissions.query({name})).state)}catch{result.push(null)}
            }
            return result
        })
        const coords=async p=>{await p.bringToFront();return p.evaluate(()=>new Promise(resolve=>navigator.geolocation.getCurrentPosition(
            ({coords:c})=>resolve([c.latitude,c.longitude,c.accuracy]),e=>resolve(["error",e.code]),{timeout:2000})))}
        const a=await ctx.newPage(origin)
        r.push(await query(a),await coords(a),await query(page))
        await ctx.setGeolocation({latitude:42,longitude:-72})
        const b=await ctx.newPage(origin)
        r.push(await coords(a),await coords(b))
        addr.hostname="localhost"
        const local=await ctx.newPage(addr.href)
        r.push(await query(local))
        await ctx.setGeolocation(null)
        r.push(await coords(b))
        const empty=await ctx.newPage(origin)
        r.push(await coords(empty))
        await ctx.setGeolocation({latitude:7,longitude:9})
        r.push(await coords(empty))
        const opened=empty.waitForEvent("popup",{timeout:3500})
        await empty.evaluate(()=>void window.open("/popup"))
        const popup=await opened
        await popup.waitForURL("**/popup",{timeout:3500})
        await popup.waitForLoadState()
        r.push(await coords(popup))
        await ctx.clearPermissions()
        r.push(await query(a),await query(await ctx.newPage(origin)))
        await ctx.close()
        const wide=await browser.newContext({permissions:["geolocation"],geolocation:{latitude:33,longitude:22}})
        const all=await wide.newPage(addr.href)
        r.push(await query(all),await coords(all))
        await wide.close()
        await page.bringToFront()
        return r
    }""")["result"]
    assert geo[:4]==[True,0,["granted","granted"],[11.25,20,25]],geo
    assert geo[5:7]==[[42,-72,0]]*2,geo
    assert geo[8:10]==[["error",2]]*2,geo
    assert geo[10:12]==[[7,9,0]]*2,geo
    assert all("granted" not in pair for pair in [geo[4],geo[7],geo[12],geo[13]]),geo
    assert geo[14][0]=="granted" and geo[15]==[33,22,0],geo
    print("Permission scopes, repeated grants, location updates, unavailability and popup inheritance passed.")


def check_location_revocation(cli):
    """A document that already used positioning must lose access on reset."""
    observed=cli("run-code",r"""async page=>{
        const origin=new URL(page.url()).origin
        const ctx=await browser.newContext({geolocation:{latitude:19,longitude:7}})
        await ctx.grantPermissions(["geolocation"],{origin})
        const a=await ctx.newPage("/first")
        await a.bringToFront()
        await a.evaluate(()=>new Promise((resolve,reject)=>{
            window.updates=[]
            window.watch=navigator.geolocation.watchPosition(p=>{
                updates.push(p.coords.latitude)
                resolve(true)
            },e=>{updates.push("error:"+e.code);reject(e)},{timeout:2500})
        }))
        const coords=()=>a.evaluate(()=>new Promise(resolve=>navigator.geolocation.getCurrentPosition(
            p=>resolve(p.coords.latitude),e=>resolve("error:"+e.code),{timeout:2200})))
        const state=()=>a.evaluate(async()=>{try{return (await navigator.permissions.query({name:"geolocation"})).state}catch(e){if(e.name==="NotSupportedError")return null;throw e}})
        const result=[await state(),await a.evaluate(()=>updates[0])]
        await ctx.clearPermissions()
        await ctx.setGeolocation({latitude:33,longitude:29})
        await a.waitForTimeout(90)
        result.push(await state(),await coords(),await a.evaluate(()=>updates))
        await ctx.grantPermissions(["geolocation"],{origin})
        await ctx.setGeolocation({latitude:47,longitude:39})
        result.push(await state(),await coords(),await a.evaluate(()=>updates))
        await a.evaluate(()=>navigator.geolocation.clearWatch(watch))
        await ctx.close()
        await page.bringToFront()
        return result
    }""")["result"]
    # The Windows shell may not expose a native state with no grant.
    assert observed[2] in (None,"prompt","denied"),observed
    assert observed[:2]==["granted",19] and observed[3:] == [
        "error:1",[19,"error:1"],"granted",47,[19,"error:1"]],observed
    print("WebKit revokes cached geolocation and watches across reauthorization.")


def check_emulation(cli):
    """Check native overrides through live pages, a popup and the request context."""
    result=cli("run-code",r"""async page=>{
        const inspect=async p=>p.evaluate(async()=>{
            const headers=await fetch("/headers").then(r=>r.json())
            const lower=Object.fromEntries(Object.entries(headers).map(([k,v])=>[k.toLowerCase(),v]))
            const fmt=Intl.DateTimeFormat().resolvedOptions()
            return [navigator.language,fmt.locale,fmt.timeZone,navigator.userAgent,lower["user-agent"],lower["accept-language"],navigator.onLine]
        })
        const base=new URL(page.url())
        const original=browser.userAgent()
        const ctx=await browser.newContext({locale:"fr-FR",userAgent:"LocalAgent/3",timezoneId:"Asia/Tokyo",bypassCSP:true})
        const a=await ctx.newPage("/script-policy")
        const result=[await a.evaluate(()=>!!window.first),await inspect(a)]
        const cross=new URL(page.url())
        cross.hostname="localhost"
        await a.goto(cross.href)
        result.push(await inspect(a))
        const b=await ctx.newPage("/script-policy")
        await a.evaluate(url=>new Promise(resolve=>{
            const f=document.createElement("iframe")
            f.src=url
            f.name="nested"
            f.onload=()=>resolve(true)
            document.body.append(f)
        }),base.href)
        const frame=a.frame("nested")
        const current=p=>p.evaluate(()=>navigator.userAgent)
        result.push(await current(frame))
        await ctx.setUserAgent("Agent/4")
        result.push(await inspect(a),await current(frame),await inspect(b))
        const popup=a.waitForEvent("popup",{timeout:5000})
        await a.evaluate(()=>{window.open("/popup")})
        const child=await popup
        await child.waitForURL("**/popup")
        result.push(await inspect(child))
        await child.evaluate(()=>Object.defineProperty(navigator,"userAgent",{value:"site",configurable:true})&&true)
        await ctx.setUserAgent("Next/5")
        const headers=await (await ctx.request.get(base.origin+"/headers")).json()
        result.push(await current(child),await current(a),await current(frame),headers["user-agent"])
        await a.reload()
        result.push(await inspect(a))
        const offline=p=>p.evaluate(async()=>[navigator.onLine,
            await fetch("/headers",{cache:"no-store"}).then(()=>true,()=>false)])
        await ctx.setOffline(true)
        result.push(await offline(a),await offline(b),await offline(page))
        await ctx.setOffline(false)
        result.push(await offline(a),await current(page)===original,browser.userAgent()===original)
        await ctx.close()
        const normal=await browser.newContext()
        const blocked=await normal.newPage("/script-policy")
        result.push(await blocked.evaluate(()=>typeof window.first))
        await normal.close()
        const no=await browser.newContext({javaScriptEnabled:false})
        const fresh=await no.newPage("/first")
        result.push(await fresh.evaluate(()=>typeof window.first),await fresh.locator("input").count(),
            await fresh.evaluate(async()=>[1,2,3]),await fresh.evaluate(()=>undefined),await fresh.evaluate(()=>NaN).then(Number.isNaN))
        await no.close()
        await page.bringToFront()
        return result
    }""")["result"]
    def expected(agent):
        return ["fr-FR","fr-FR","Asia/Tokyo",agent,agent,"fr-FR",True]
    assert result==[True,expected("LocalAgent/3"),expected("LocalAgent/3"),"LocalAgent/3",
        expected("Agent/4"),"Agent/4",expected("Agent/4"),expected("Agent/4"),"site","Next/5","Next/5","Next/5",
        expected("Next/5"),[False,False],[False,False],[True,True],[True,True],True,True,
        "undefined","undefined",1,[1,2,3],None,True],result
    print("User agent, language, timezone, script policy, popup inheritance and offline context passed.")


def check_media(cli, tab, engine):
    """Validate media, viewport reset, native tap events and tab targeting."""
    one=cli("tab-new","/first","--isolated-context=connections")["tab"]
    identity=r"""const type=browser.browserType()
        return [type.name(),type==={chromium,firefox,webkit}[type.name()],browser.isConnected(),
            /^\d/.test(browser.version()),browser.userAgent()===await page.evaluate(()=>navigator.userAgent),
            page.context().name,page.id(),page.viewportSize()]"""
    direct=cli("await page.title();"+identity,entry="run")["result"]
    wrapped=cli("run-code","async page=>{"+identity+"}")["result"]
    assert direct==wrapped==[engine or "chromium",True,True,True,True,"connections",one,
                             {"width":877,"height":533}],(direct,wrapped)
    two=cli("run-code",'async page=>(await page.context().newPage("/two")).id()')["result"]
    def online(target):
        return cli("eval","navigator.onLine","--tab="+target)["result"]
    cli("network-state-set","offline")
    assert not online(one) and not online(two) and online(tab)
    cli("network-state-set","online")
    assert online(one) and online(two)
    if engine in ("firefox","webkit"):
        err=cli("network-state-set","offline","--tab="+one,fail=True)
        assert "--context-wide" in err["error"],err
        assert online(one) and online(two)
    else:
        cli("network-state-set","offline","--tab="+one)
        assert not online(one) and online(two)
        cli("network-state-set","online","--tab="+one)
    cli("set-color-scheme","dark","--context-wide")
    dark='matchMedia("(prefers-color-scheme: dark)").matches'
    assert cli("eval",dark,"--tab="+one)["result"] and cli("eval",dark,"--tab="+two)["result"]
    cli("set-color-scheme","light","--tab="+one)
    assert not cli("eval",dark,"--tab="+one)["result"] and cli("eval",dark,"--tab="+two)["result"]
    cli("set-color-scheme","invalid",fail=True)
    cli("set-user-agent","Isolated/1","--context-wide")
    assert cli("eval","navigator.userAgent","--tab="+one)["result"]=="Isolated/1"
    assert cli("eval","navigator.userAgent","--tab="+tab)["result"]!="Isolated/1"
    cli("context-close","connections")
    cli("tab-select",tab)
    print("CLI tab overrides and network isolation passed.")

    media = cli("run-code",r"""async page=>{
        const ctx=await browser.newContext({viewport:{width:633,height:445},screen:{width:900,height:715},deviceScaleFactor:2,hasTouch:true,
            colorScheme:"dark",reducedMotion:"reduce",contrast:"more",forcedColors:"active"})
        const p=await ctx.newPage("/first")
        const read=async p=>[p.viewportSize(),await p.evaluate(()=>[innerWidth,innerHeight,screen.width,screen.height,devicePixelRatio,"ontouchstart" in window||!!window.TouchEvent,
            ...["print","(prefers-color-scheme: dark)","(prefers-reduced-motion: reduce)","(prefers-contrast: more)","(forced-colors: active)"].map(s=>matchMedia(s).matches)])]
        const result=[await read(p)]
        await p.setViewportSize({width:716,height:511})
        await p.emulateMedia({media:"print"})
        result.push(await read(p))
        const cross=new URL(page.url())
        cross.hostname="localhost"
        await p.goto(cross.href)
        result.push(await read(p))
        await p.emulateMedia({media:null,colorScheme:"light",contrast:"no-preference",reducedMotion:"no-preference",forcedColors:"none"})
        result.push(await read(p))
        const b=await ctx.newPage("/two")
        result.push(await read(b))
        await p._run("reset-viewport",{})
        result.push(await read(p),await read(b))
        await ctx.close()
        await page.bringToFront()
        return result
    }""")["result"]
    initial = [{"width":633,"height":445},[633,445,900,715,2,True,False,True,True,True,True]]
    # Firefox uses the print color scheme when emulating a print device.
    resized = [{"width":716,"height":511},[716,511,716,511,2,True,True,engine!="firefox",True,True,True]]
    cleared = [resized[0],resized[1][:6]+[False]*5]
    assert media[:5]==[initial,resized,resized,cleared,initial],media
    assert media[5]==[initial[0],initial[1][:6]+[False]*5] and media[6]==initial,media
    print("Viewport, screen, scale and media across renderer changes and reset passed.")

    tapped=cli("run-code",r"""async page=>{
        const ctx=await browser.newContext({viewport:{width:690,height:499},hasTouch:true})
        const p=await ctx.newPage("/first")
        const prep=()=>p.evaluate(()=>{
            window.taps=[]
            const button=document.querySelector("button")
            for(const name of ["touchstart","touchend","click"]) button.addEventListener(name,e=>taps.push([e.type,e.isTrusted]))
            return "ontouchstart" in window||!!window.TouchEvent
        })
        const results=[await prep()]
        await p.getByRole("button").tap()
        await p.waitForFunction(()=>window.taps.length>=3,null,{timeout:3000})
        results.push(await p.evaluate(()=>window.taps))
        await p.reload()
        results.push(await prep())
        const box=await p.getByRole("button").boundingBox()
        await p.touchscreen.tap(box.x+2,box.y+2)
        await p.waitForFunction(()=>window.taps.length>=3,null,{timeout:3000})
        results.push(await p.evaluate(()=>window.taps))
        await ctx.close()
        await page.bringToFront()
        return results
    }""")["result"]
    assert tapped==[True,[["touchstart",True],["touchend",True],["click",True]]]*2,tapped
    print("Trusted locator and coordinate taps passed.")


def check_workers(cli):
    """Keep remote handles, console messages and WebSockets on the originating worker."""
    # Grant the same origin two independent partitions. Registration
    # must be decided before the first page script can take a reference.
    start=len(Page.visits)
    result=cli("run-code",r"""async page=>{
        const url=new URL("/first",page.url()).href
        const answers=[]
        for(const serviceWorkers of ["block","allow"]){
            const ctx=await browser.newContext({serviceWorkers})
            const p=await ctx.newPage(url)
            answers.push(await p.evaluate(async()=>{
                const worker=await navigator.serviceWorker.register("/scope.js")
                return !!worker
            }))
            await ctx.close()
        }
        // Closing the selected tab deliberately leaves no implicit
        // replacement. Restore the caller's page for the next command.
        await page.bringToFront()
        return answers
    }""")["result"]
    assert result==[False,True] and Page.visits[start:].count("/scope.js")==1,result
    # A context worker must stay reachable with no open tabs. Its
    # requests have an owner but no frame, including while paused.
    services=cli("run-code",r"""async page=>{
        if(browser.browserType().name()!=="chromium")return null
        const ctx=await browser.newContext()
        const p=await ctx.newPage(new URL("/first",page.url()).href)
        const opened=ctx.waitForEvent("serviceworker",{timeout:5000,predicate:w=>w.url().endsWith("/scope.js")})
        await p.evaluate(async()=>{
            await navigator.serviceWorker.register("/scope.js")
            await navigator.serviceWorker.ready
        })
        const sw=await opened
        const result=[ctx.serviceWorkers().includes(sw),p.workers().includes(sw),ctx.pages().length]
        const msg=p.waitForEvent("console",{timeout:3000,predicate:m=>m.text()==="from service"})
        await sw.evaluate(()=>console.log("from service"))
        const log=await msg
        result.push(log.worker()===sw,log.page()===null)
        const handle=await sw.evaluateHandle(()=>({value:41}))
        const socket=sw.waitForWebSocket({timeout:3000})
        await sw.evaluate(()=>new Promise((done,fail)=>{
            self.ws=new WebSocket(new URL("/echo",location.href).href.replace("http:","ws:"))
            ws.onopen=()=>done(true)
            ws.onerror=fail
        }))
        const channel=await socket
        const frame=channel.waitForFrameReceived({timeout:3000})
        await sw.evaluate(()=>ws.send("hello"))
        result.push(channel.worker()===sw,(await frame).payload)
        await sw.evaluate(()=>ws.close())
        await p.close()
        await browser.info()
        result.push(ctx.serviceWorkers().includes(sw),await handle.evaluate(x=>x.value+1))
        await handle.dispose()
        let source,frameless=false
        await ctx.route("**/from-scope",async route=>{
            source=route.request().serviceWorker()
            try{route.request().frame()}catch{frameless=true}
            await route.fulfill({body:"mock"})
        })
        const reply=ctx.waitForEvent("response",{timeout:3000,predicate:r=>r.url().endsWith("/from-scope")})
        result.push(await sw.evaluate(async()=>await (await fetch("/from-scope")).text()))
        const response=await reply
        result.push(source===sw,frameless,response.request().serviceWorker()===sw,
                    await response.text(),ctx.pages().length)
        const closed=sw.waitForEvent("close",{timeout:3000})
        await ctx.close()
        result.push(await closed===sw,sw.isClosed(),ctx.serviceWorkers().length)
        await page.bringToFront()
        return result
    }""")["result"]
    assert services is None or services==[
        True,False,1,True,True,True,"hello",True,42,"mock",True,True,True,"mock",0,True,True,0
    ],services
    # Windows WebKit can spend over five seconds starting a blob worker
    # before even the page receives its first message. Allow for that
    # startup independently of event delivery and termination deadlines.
    realms=cli("run-code",r"""async page=>{
        const result=[]
        const opened=page.waitForEvent("worker",{timeout:10000})
        await page.evaluate(()=>new Promise((ready,reject)=>{
            const src=URL.createObjectURL(new Blob(["self.answer=42;postMessage('ready')"],{type:"application/javascript"}))
            window.worker=new Worker(src)
            window.worker.onmessage=()=>ready(true)
            window.worker.onerror=reject
        }))
        const worker=await opened
        const object=await worker.evaluateHandle(()=>({answer:self.answer}))
        result.push(page.workers().includes(worker),await worker.evaluate(()=>self.answer),await object.evaluate(o=>o.answer+1))
        let noted
        worker.once("console",m=>{noted=m.text()})
        const log=worker.waitForConsoleMessage({timeout:3000})
        await worker.evaluate(()=>console.log("from worker"))
        if((await log).text()!=="from worker" || noted!=="from worker")throw Error("worker console")
        // Neither a later match nor worker shutdown depends on an
        // earlier asynchronous predicate ever resolving.
        const never=()=>new Promise(()=>{})
        const match=worker.waitForConsoleMessage({timeout:3000,predicate:m=>m.text()==="next"||never()})
        const lost=worker.waitForConsoleMessage({timeout:3000,predicate:never})
            .then(()=>false,e=>/worker.*closed/i.test(String(e)))
        await worker.evaluate(()=>{console.log("pending");console.log("next")})
        if((await match).text()!=="next")throw Error("blocked match")
        const closed=worker.waitForClose({timeout:3000})
        await page.evaluate(()=>window.worker.terminate())
        await closed
        if(!await lost)throw Error("blocked worker close")
        result.push(page.workers().length)
        return result
    }""")["result"]
    assert realms==[True,42,43,0],realms
    print("Dedicated Worker handles, console and termination passed.")
    sockets=cli("run-code",r"""async page=>{
        const url=page.url().replace("http:","ws:").replace(/\/[^/]*$/,"/echo")
        const seen=[]
        const created=page.waitForEvent("worker",{timeout:10000})
        await page.evaluate(()=>new Promise(ready=>{
           const js="self.onmessage=e=>{self.ws=new WebSocket(e.data);ws.onopen=()=>postMessage('ok')};postMessage('ready')"
           window.creator=new Worker(URL.createObjectURL(new Blob([js],{type:"application/javascript"})))
           creator.onmessage=()=>ready(true)
        }))
        const worker=await created
        const workerSocket=worker.waitForWebSocket({timeout:3000})
        await page.evaluate(url=>new Promise(done=>{
            creator.onmessage=()=>done(true)
            creator.postMessage(url)
        }),url)
        const other=await workerSocket
        const response=other.waitForEvent("framereceived",{timeout:3000})
        await worker.evaluate(()=>ws.send("worker"))
        seen.push(other.worker()===worker,(await response).payload)
        await page.evaluate(()=>creator.terminate())
        return seen
    }""")["result"]
    assert sockets==[True,"worker"],sockets
    print("Worker WebSocket identity and events passed.")

    # Let the host page terminate a worker waiting on an unresolved
    # promise. Neither a 30s timeout nor the next command may be
    # needed to unblock that evaluation.
    result=cli("run-code",r"""async page=>{
        const ctx=page.context()
        const other=await ctx.newPage(new URL("/second",page.url()).href)
        const start=async p=>{
            const known=p.waitForEvent("worker",{timeout:10000})
            await p.evaluate(()=>new Promise((done,reject)=>{
                window.w=new Worker(URL.createObjectURL(new Blob(["self.mark=9;postMessage('ok')"],{type:"application/javascript"})))
                w.onerror=reject
                w.onmessage=()=>{w.onmessage=()=>w.terminate();done(true)}
            }))
            return await known
        }
        const a=await start(page)
        const b=await start(other)
        let crossed=false,expired=false,stopped=false
        const variable=await a.evaluateHandle(()=>({list:[2,4]}))
        const prop=await variable.getProperty("list")
        const result=[(await prop.jsonValue())[1],a.id()!==b.id(),other.workers().length,page.workers().length]
        try{await b.evaluate(x=>x.list,variable)}catch{crossed=true}
        if(await a.evaluate(async()=>await Promise.resolve(9))!==9)throw Error("Promise lost")
        const begin=Date.now()
        try{await a.evaluate(()=>{postMessage('stop');return new Promise(()=>{})})}catch{stopped=true}
        result.push(Date.now()-begin<4500)
        await page.waitForTimeout(50)
        try{await variable.evaluate(x=>x.list)}catch{expired=true}
        result.push(crossed,expired,stopped,a.isClosed(),page.workers().length,await b.evaluate(()=>mark))
        const closed=b.waitForClose({timeout:3500})
        await other.goto(new URL("/child",page.url()).href.replace("127.0.0.1","localhost"))
        await closed
        result.push(b.isClosed(),other.workers().length)
        await other.close()
        await page.bringToFront()
        return result
    }""")["result"]
    assert result==[4,True,1,1,True,True,True,True,True,0,9,True,0],result
    print("Worker isolation, interrupted evaluation and navigation cleanup passed.")


def check_devices(cli, tab, engine):
    """Compare configured metrics to live pages, including a tab without a viewport tag."""
    names = cli("devices")["result"]
    assert len(names) == len(set(names)) == 207 and "iPhone 15 landscape" in names
    phone = cli("devices","iPhone 15")["result"]
    assert phone["screen"] == {"width":393,"height":852} and phone["viewport"] == {"width":393,"height":659}
    assert cli('return devices["iPhone 15"]',entry="run")["result"] == phone
    cli("devices","unknown-device",fail=True)
    cli("-s","device","open","--mobile","--device=Pixel 10","--config=browser.json",fail=True)
    cli("-s","device","open","--device=missing","--config=browser.json",fail=True)
    cli("-s","device","open","--viewport-size=0x300","--config=browser.json",fail=True)
    if engine=="firefox":
        cli("-s","device","open","--mobile","--config=browser.json",fail=True)
        device,flag="Pixel 10","--device=Pixel 10"
    else:
        device,flag=("iPhone 17" if engine=="webkit" else "Pixel 10"),"--mobile"
    data=cli("devices",device)["result"]
    def mobile(*args,**kw):
        return cli("-s","device",*args,**kw)
    mobile("open","/first","--config=browser.json",flag,"--viewport-size=402x695")
    try:
        settings=mobile("get-config")["result"]
        assert settings["device"]==device and settings["viewport"]=={"width":402,"height":695},settings
        first=mobile("run-code",r"""async page=>{
            const initial=page.viewportSize()
            await page.setViewportSize({width:405,height:680})
            await page.setContent('<meta name="viewport" content="width=device-width,initial-scale=1">')
            return [initial,page.viewportSize(),await page.evaluate(()=>[innerWidth,innerHeight,devicePixelRatio,navigator.userAgent])]
        }""")["result"]
        assert first==[settings["viewport"],{"width":405,"height":680},[405,680,data["deviceScaleFactor"],data["userAgent"]]],first
        mobile("resize","420","701","--context-wide")
        assert mobile("eval","[innerWidth,innerHeight]")["result"]==[420,701]
    finally:
        mobile("close")
    assert cli("eval","innerWidth","--tab="+tab)["result"] == 877
    values=cli("run-code",r"""async page=>{
        const one=await browser.newContext({device:"iPhone 15"})
        const two=await browser.newContext({...devices["Pixel 10"],viewport:{width:415,height:691},userAgent:"PhoneDemo/1"})
        const create=async ctx=>{
            const p=await ctx.newPage("/first")
            await p.setContent('<meta name="viewport" content="width=device-width,initial-scale=1"><button>OK</button>')
            return p
        }
        const read=async p=>[p.viewportSize(),await p.evaluate(()=>[innerWidth,innerHeight,screen.width,screen.height,
            devicePixelRatio,navigator.userAgent,screen.orientation.type,"ontouchstart" in window||!!window.TouchEvent])]
        const a=await create(one)
        const b=await create(two)
        const out=[await read(a),await read(b)]
        await a.setViewportSize({width:671,height:345})
        out.push(await read(a),await read(b))
        await one.close()
        await two.close()
        for (const invalid of [{device:"unknown"},{viewport:null,deviceScaleFactor:2},{viewport:null,isMobile:true},
                {viewport:{width:123,height:55.8}},{device:"Pixel 10",mobile:true}]){
            try{await browser.newContext(invalid);out.push(false)}catch{out.push(true)}
        }
        await page.bringToFront()
        return out
    }""")["result"]
    def expected(w,h,sw,sh,ua,orientation="portrait-primary"):
        screen=[w,h] if engine=="firefox" else [sw,sh]
        return [{"width":w,"height":h},[w,h,*screen,3,ua,orientation,True]]
    one=expected(393,659,393,852,phone["userAgent"])
    two=expected(415,691,360,808,"PhoneDemo/1")
    assert values==[one,two,expected(671,345,671,345,phone["userAgent"],"landscape-primary"),two]+[True]*5,values
    print("Device catalog, explicit and generic phones, rotated pages and isolated overrides passed.")


def check_web_assertions(cli):
    """Exercise strict, list, accessibility and asynchronous page assertions."""
    result=cli("run-code",r"""async page=>{
        const ctx=await browser.newContext({baseURL:page.url()})
        const p=await ctx.newPage("/assertions")
        await p.setContent('<title>  Test   Title </title><style>#customer::before {content:"ok";color:rgb(7,12,55)}</style>'+
            '<div id=customer role=alert aria-label="Buyer" aria-description="Temporary alert" class="first active">ALPHA   abc</div>'+
            '<div role=alert aria-label="Buyer" class="two active" aria-describedby="message">BETA</div>'+
            '<input id=name required aria-describedby="message" aria-errormessage="a b" data-check="A b">'+
            '<span hidden id=message>Contact   name</span><span id=a>Missing.</span><span id=b>Try again.</span>'+
            '<input type=checkbox><select multiple><option value=red selected>Red</option><option value=blue selected>Blue</option></select>'+
            '<button aria-pressed="mixed">Toggle</button><article></article><section style="height:10px;overflow:hidden"><div id=tall style="height:100px"></div></section>')
        const check=expect.configure({timeout:2000})
        await check(p).toHaveURL("/assertions")
        await check(p).toHaveURL(url=>url.pathname==="/assertions")
        await check(p).toHaveTitle("Test Title")
        const alerts=p.getByRole("alert",{name:"Buyer"})
        await check(alerts).toHaveCount(2)
        await check(alerts).toContainClass(["active first","active"])
        await check(alerts).toHaveClass([/first/,"two active"])
        await check(alerts).toHaveText(["alpha abc",/beta/g],{ignoreCase:true})
        await check(alerts).toContainText(["BETA"])
        const buyer=p.getByRole("alert",{name:"Buyer",description:/temporary/i})
        await check(buyer).toHaveId("customer")
        await check(buyer).toHaveCSS("color","rgb(7, 12, 55)",{pseudo:"::before"})
        await check(buyer).not.toHaveText(/alpha/i,{ignoreCase:false})
        await check(buyer).toHaveAccessibleDescription("TEMPORARY ALERT",{ignoreCase:true})
        await check(alerts.last()).toHaveAccessibleDescription("Contact name")
        const input=p.locator("#name")
        await check(input).toHaveAttribute("required",{timeout:500})
        await check(input).not.toHaveAttribute("missing")
        await check(input).toHaveAttribute("data-check","a B",{ignoreCase:true})
        await check(input).toHaveAccessibleErrorMessage("Missing. Try again.")
        await check(input).toBeEmpty()
        await input.fill("Ready")
        await check(input).toHaveAccessibleErrorMessage("")
        await check(input).toHaveValue("Ready")
        await check(p.locator("select")).toHaveValues(["red",/bl/])
        const box=p.getByRole("checkbox")
        await box.evaluate(el=>{el.indeterminate=true;el.extra={key:42}})
        await check(box).toBeChecked({indeterminate:true})
        await check(p.getByRole("checkbox",{checked:"mixed"})).toHaveCount(1)
        await check(p.getByRole("button",{pressed:"mixed"})).toHaveCount(1)
        await check(p.getByRole("button",{pressed:false})).toHaveCount(0)
        await check(box).toHaveJSProperty("extra",{key:42})
        await check(box).toHaveJSProperty("extra.key",42)
        await check(box).toHaveJSProperty("absent",undefined)
        await check(box).not.toHaveJSProperty("absent.key",undefined)
        await box.evaluate(el=>{el.meta={date:new Date(2000)};el.meta.self=el.meta})
        const meta={date:new Date(2000)}
        Object.defineProperty(meta,"self",{enumerable:true,get:()=>meta})
        await check(box).toHaveJSProperty("meta",meta)
        await check(p.locator("#tall")).toBeInViewport({ratio:0.05})
        await check(p.locator("#tall")).not.toBeInViewport({ratio:0.9})
        const later=p.locator("article button")
        await check(later).toBeHidden({timeout:1})
        await check(later).toBeAttached({attached:false,timeout:1})
        await check(later).not.toBeVisible({timeout:1})
        await check(later).toBeVisible({visible:false})
        await check(later).not.toBeAttached()
        let missing=false,strict=false
        try{await check(later).not.toHaveText("ignored",{timeout:120})}catch(e){missing=true}
        try{await check(alerts).toHaveText("BETA")}catch(e){strict=true}
        await p.evaluate(()=>setTimeout(()=>document.querySelector("article").innerHTML="<button>Continue</button>",120))
        await check(later).toHaveText("Continue")
        await p.setContent('<header></header><main><header></header><h2 aria-level="5">A</h2>'+
            '<section></section><section aria-label="Items"></section><form></form><form aria-label="Signup"></form>'+
            '<input type="search" list="cities"><datalist id="cities"><option>Town</option></datalist>'+
            '<select><option>Available</option><option hidden>Other</option></select>'+
            '<table role="grid"><tr><td>Cell</td></tr></table><ul role="presentation"><li>Ignored</li></ul>'+
            '<div role="group" aria-disabled="true"><button>Blocked</button><button aria-disabled="false">Allowed</button></div>'+
            '<div id=zero role=button></div><button aria-hidden=true id=hidden>Hidden</button>'+
            '<details><summary>Details</summary><button>Closed</button></details><div id=host><button slot=missing>Unused</button></div></main>')
        await p.locator("#host").evaluate(el=>{el.attachShadow({mode:"open"}).innerHTML="<slot></slot><button aria-expanded=false>Inside</button>"})
        for(const role of ["region","banner","form","gridcell","option"])await check(p.getByRole(role)).toHaveCount(1)
        await check(p.getByRole("heading",{level:2})).toHaveCount(1)
        await check(p.getByRole("combobox")).toHaveCount(2)
        await check(p.getByRole("listitem")).toHaveCount(0)
        await check(p.getByRole("button",{disabled:true})).toHaveText("Blocked")
        await check(p.getByRole("button",{expanded:false})).toHaveText("Inside")
        await check(p.getByRole("button")).toHaveCount(4)
        await check(p.getByRole("button",{includeHidden:true})).toHaveCount(7)
        await check(p.locator("#zero")).toBeHidden()
        await check(p.locator("#hidden")).toBeVisible()
        await p.setContent('<style>#order:before{content:"Buy "}#order:after{content:"!"}</style>'+
            '<label for=full>First</label><label for=full>Last</label><input id=full placeholder=Fallback>'+
            '<button id=order aria-describedby="info">Today<img alt=" Now"><span hidden>Later</span></button>'+
            '<span id=info hidden>See <i aria-label="cart">basket</i></span>'+
            '<button aria-labelledby="one two two" aria-label=Ignored>Own</button><span hidden id=one>One</span><span id=two>Two</span>'+
            '<button aria-labelledby="self two" id=self>Before</button><fieldset><legend>Contact</legend></fieldset>'+
            '<table><caption>Sales</caption><tr><td>East</td><td>20</td></tr></table>'+
            '<div role=button id=action><span slot=action>Item</span></div><input type=file>')
        await p.locator("#action").evaluate(el=>{el.attachShadow({mode:"open"}).innerHTML="<span>Choose</span><slot name=action></slot>"})
        await check(p.getByRole("textbox",{name:"First Last",exact:true})).toHaveId("full")
        for(const label of ["First","Last"])await check(p.getByLabel(label,{exact:true})).toHaveId("full")
        await check(p.getByLabel("First Last")).toHaveCount(0)
        await check(p.getByLabel("One")).toHaveText("Own")
        await check(p.getByLabel("Ignored")).toHaveCount(0)
        await check(p.getByRole("button",{name:"Buy Today Now !",description:"See cart",exact:true})).toHaveId("order")
        await check(p.getByRole("button",{name:"Later",includeHidden:true})).toHaveId("order")
        await check(p.getByRole("button",{name:"One Two",exact:true})).toHaveText("Own")
        await check(p.getByRole("button",{name:"Before Two",exact:true})).toHaveId("self")
        await check(p.getByRole("button",{name:"Choose Item",exact:true})).toHaveId("action")
        await check(p.getByRole("button",{name:"Choose File",exact:true})).toHaveCount(1)
        for(const [role,name] of [["group","Contact"],["table","Sales"],["row","East 20"]])
            await check(p.getByRole(role,{name,exact:true})).toHaveCount(1)
        await p.setContent('<button title=Start>Go</button><button aria-description="Restart now">Go now</button>'+
            '<button aria-pressed=mixed>Go-home</button><button hidden>Go later</button><h2>Heading</h2>')
        await check(p.locator('role=button[name="go"i]')).toHaveText("Go")
        await check(p.getByRole("button",{name:"go"})).toHaveCount(3)
        await check(p.locator('role=button[name|="Go"]')).toHaveCount(2)
        await check(p.locator("role=button[name~='now']")).toHaveText("Go now")
        await check(p.locator('role=button[name*="go"]')).toHaveCount(0)
        const bySuffix=p.locator('role=BUTTON[name$="NOW"i][description^="Rest"]')
        await check(bySuffix).toHaveText("Go now")
        expect(bySuffix.toString()).toContain('locator(')
        await check(p.locator('role=button[name=/Go.*/][description="start"i]')).toHaveCount(1)
        await check(p.locator('role=button[pressed="mixed"]')).toHaveText("Go-home")
        await check(p.locator('role=button[include-hidden][name$="later"]')).toHaveCount(1)
        await check(p.locator('role=heading[level="2"]')).toHaveCount(1)
        await p.locator('button').first().evaluate(el=>el.setAttribute("aria-busy","TRUE"))
        await check(p.locator('role=button[busy]')).toHaveText("Go")
        await check(p.getByRole("button",{busy:false})).toHaveCount(2)
        let rejected=0
        for(const selector of ['role=button[name]','role=button[checked=false]','role=button[name*=/Go/]']){
            try{await p.locator(selector).count()}catch{rejected++}
        }
        expect(rejected).toBe(3)
        await ctx.close()
        await page.bringToFront()
        return [missing,strict]
    }""")["result"]
    assert result==[True,True],result
    print("Web assertions, description filters, clip ratios, strictness and retry on missing elements passed.")

    # A predicate is re-evaluated in each new document. Suspending an
    # unresolved promise must let another promise abort it without
    # disposing a handle that belongs to the same script.
    waits=cli("run-code",r"""async page=>{
        const p=await page.context().newPage()
        try{
            await p.setContent('<button hidden>off</button><button>on</button><div id="state">initial</div><iframe srcdoc="<b>old</b>"></iframe>')
            const buttons=p.locator("button"),live=buttons.visible()
            const result=[await live.textContent()]
            await p.evaluate(()=>document.querySelectorAll("button").forEach(el=>el.hidden=!el.hidden))
            result.push(await live.textContent())
            const value=await p.evaluateHandle(()=>({text:"ok"}))
            const state=p.locator("#state")
            const done=await state.waitForFunction(async(el,want)=>{
                await Promise.resolve()
                if(el.textContent===want.text)return el
                el.outerHTML='<div id=state>ok</div>'
                return false
            },value,{timeout:3500})
            result.push(done===undefined,await state.textContent(),await value.evaluate(o=>o.text))
            await value.dispose()
            const sub=p.frameLocator("iframe").locator("b")
            await sub.waitForFunction(el=>{
                if(el.textContent==="new")return true
                const frame=parent.document.createElement("iframe")
                frame.srcdoc="<b>new</b>"
                parent.setTimeout(()=>parent.document.querySelector("iframe").replaceWith(frame),0)
                return false
            },undefined,{timeout:4500})
            result.push(await sub.textContent())
            const reject=async(fn,re)=>{
                try{await fn();return "no error"}catch(e){return re.test(String(e))||String(e)}
            }
            result.push(await reject(()=>buttons.waitForFunction(()=>true,null,{timeout:1500}),/strict/i))
            result.push(await reject(()=>state.waitForFunction(async()=>{throw Error("rejected condition")},null,{timeout:1500}),/rejected condition/))
            result.push(await reject(()=>state.waitForFunction(()=>0,null,{timeout:200}),/timed out|timeout/i))
            const retained=await p.evaluateHandle(()=>({id:19}))
            const controller=new AbortController()
            const reason=new Error("end wait")
            const active=state.waitForFunction(()=>new Promise(()=>{}),null,{signal:controller.signal,timeout:5000})
                .then(()=>false,e=>[e.name,e.cause===reason])
            await p.waitForTimeout(70)
            controller.abort(reason)
            result.push(await active,await state.count(),await retained.evaluate(o=>o.id))
            await retained.dispose()
            const concurrent=state.waitForFunction(el=>el.hasAttribute("data-done"),null,{timeout:4000})
            await state.evaluate(el=>el.setAttribute("data-done",""))
            await concurrent
            result.push(await state.getAttribute("data-done"))
            // A promise left in the old document must not hold the
            // replacement hostage. A successful wait owns a live handle.
            const pageReady=p.waitForFunction(()=>location.pathname==='/first'?window.ready:new Promise(()=>{}),null,{timeout:8000})
            await p.waitForTimeout(45)
            await p.goto("/first")
            await p.evaluate(()=>window.ready={answer:42})
            const ready=await pageReady
            result.push(await ready.jsonValue())
            await ready.dispose()
            result.push(await reject(()=>p.waitForFunction(()=>true,null,{polling:-2}),/poll/i))
            return result
        }finally{
            await p.close()
            await page.bringToFront()
        }
    }""")["result"]
    assert waits==["on","off",True,"ok","ok","new",True,True,True,["AbortError",True],1,19,"",{"answer":42},True],waits
    print("Live visibility filters, locator predicates, replacement frames and scoped abort passed.")


def check_locator_handlers(cli):
    """Retry only before dispatch and isolate each handler from its caller."""
    result=cli("run-code",r"""async page=>{
        const p=await page.context().newPage("/overlay")
        await p.setContent('<button id=buy>Buy</button><aside hidden style="position:fixed;inset:0;background:#eee;z-index:1">'+
            '<button id=dismiss style="margin:80px">Dismiss</button></aside><input id=field>')
        await p.evaluate(()=>{
            const buy=document.querySelector("#buy"),panel=document.querySelector("aside")
            window.presses=0
            window.hits=0
            window.show=()=>{panel.hidden=false}
            window.hide=()=>{panel.hidden=true;buy.hidden=false;document.querySelector("#field").disabled=false}
            buy.onmouseover=()=>{if(window.remaining>0){--window.remaining;window.show()}}
            buy.onmousedown=()=>window.presses++
            buy.onclick=()=>window.hits++
            document.querySelector("#dismiss").onclick=()=>setTimeout(window.hide,40)
        })
        const target=p.locator("#buy"),trigger=p.getByRole("button",{name:"Dismiss",exact:true})
        let count=0
        await p.addLocatorHandler(trigger,async loc=>{
            expect(loc).toBe(trigger)
            count++
            await loc.click()
        })
        await p.evaluate(()=>window.remaining=2)
        // The Windows WebKit shell may acknowledge its first trusted
        // pointer move after five seconds, including on an official peer.
        await target.click({timeout:12000})
        expect([count,await p.evaluate(()=>window.presses),await p.evaluate(()=>window.hits)]).toEqual([2,1,1])
        await p.evaluate(()=>{window.show();document.querySelector("#buy").hidden=true})
        await expect(target).toBeVisible({timeout:2500})
        await p.evaluate(()=>{document.querySelector("#buy").hidden=true;setTimeout(window.show,160)})
        await target.waitFor({timeout:2500})
        await p.evaluate(()=>{document.querySelector("#field").disabled=true;setTimeout(window.show,160)})
        await p.locator("input").fill("written",{timeout:2500})
        await expect(p.locator("input")).toHaveValue("written")
        expect(count).toBe(5)
        await p.evaluate(()=>window.show())
        await target.click({force:true})
        expect(count).toBe(5)
        expect(await trigger.isVisible()).toBe(true)
        await p.removeLocatorHandler(p.getByRole("button",{exact:true,name:"Dismiss"}))
        let blocked=false
        try{await target.click({timeout:250})}catch(e){blocked=true}
        expect(blocked).toBe(true)
        expect(await p.evaluate(()=>window.hits)).toBe(1)
        await p.evaluate(()=>window.hide())
        let checks=0
        await p.addLocatorHandler(p.locator("body"),async()=>{checks++},{times:2,noWaitAfter:true})
        for(let i=0;i<3;i++)await target.click()
        const outcome=[count,checks,await p.evaluate(()=>window.hits)]
        await p.close()
        await page.bringToFront()
        return outcome
    }""")["result"]
    assert result==[5,2,4],result
    print("Locator handlers, post-hover targeting, retry, strict click counts, removal and force passed.")

    result=cli("run-code",r"""async page=>{
        const p=await page.context().newPage("/timeout")
        await p.setContent('<button id=buy>Buy</button><aside style="position:fixed;inset:0">Overlay</aside>')
        const target=p.locator("#buy"),trigger=p.locator("aside")
        let entered=0,release,finished
        const resume=new Promise(r=>{release=r}),done=new Promise(r=>{finished=r})
        await p.addLocatorHandler(trigger,async panel=>{
            entered++
            await resume
            await panel.evaluate(el=>el.hidden=true)
            finished()
        })
        const attempts=[]
        for(let i=0;i<2;i++){
            try{await target.click({timeout:320});attempts.push("clicked")}
            catch(e){attempts.push(e.message)}
        }
        expect(entered).toBe(1)
        release()
        await done
        await target.click()
        await p.removeLocatorHandler(trigger)
        await trigger.evaluate(el=>el.hidden=false)
        let waited=0
        await p.addLocatorHandler(trigger,async ()=>{waited++})
        try{await target.click({timeout:330})}catch(e){attempts.push(e.message)}
        await p.removeLocatorHandler(trigger)
        await trigger.evaluate(el=>el.remove())
        await p.evaluate(()=>{
            const frame=document.createElement("iframe")
            frame.srcdoc="<button>Child</button>"
            document.body.appendChild(frame)
        })
        const child=p.frameLocator("iframe").getByRole("button",{name:"Child"})
        await child.waitFor()
        await p.addLocatorHandler(child,async ()=>{await p.locator("iframe").evaluate(el=>el.remove())})
        await target.click({timeout:2000})
        await expect(child).toBeHidden({timeout:500})
        await expect(p.locator("iframe")).toHaveCount(0)
        // The surviving parent also has a button. Collection operations
        // must see zero children and still receive the supplied argument.
        const missing=p.frameLocator("iframe").locator("button")
        expect(await missing.evaluateAll((items,n)=>[items.length,n,document.title],73)).toEqual([0,73,""])
        expect(await missing.allTextContents()).toEqual([])
        await missing.waitFor({state:"hidden",timeout:750})
        await missing.waitFor({state:"detached",timeout:750})
        // An exception during a retry abandons the click, never its sibling handles.
        const independent=await p.evaluateHandle(()=>({status:"alive"}))
        await p.addLocatorHandler(p.locator("dialog"),async()=>{throw Error("manual approval")})
        await p.evaluate(()=>{
            window.clicks=0
            const button=document.querySelector("button")
            button.onclick=()=>window.clicks++
            button.onmouseover=()=>document.body.appendChild(document.createElement("dialog")).showModal()
        })
        await p.mouse.move(500,250)
        let rejected=false
        try{await target.click({timeout:1600})}catch(e){rejected=e.message.includes("manual approval")}
        expect([rejected,await p.evaluate(()=>window.clicks),await independent.evaluate(x=>x.status)]).toEqual([true,0,"alive"])
        await independent.dispose()
        let other=false
        try{await page.addLocatorHandler(target,async ()=>{})}catch(e){other=true}
        await p.close()
        await page.bringToFront()
        return {entered,waited,attempts,other}
    }""")["result"]
    assert result["other"] and result["entered"]==result["waited"]==1,result
    assert len(result["attempts"])==3 and "clicked" not in result["attempts"],result
    assert "Timeout 320ms" in result["attempts"][0] and "hidden" in result["attempts"][2],result
    print("Handler deadlines, pending promises, detached frames and tab ownership passed.")


def check_selector_engines(cli, root):
    """Keep selector source, lookup arguments and mutable document state separate."""
    code=r"""async page=>{
        const txt="a 'b\"() / \\\\ ; >> nth=1\n"
        const make=()=>({
            queryAll(root,text) {
                return Array.from(root.querySelectorAll("[data-key]")).filter(el=>el.dataset.key===text)
            }
        })
        await selectors.register("key",make)
        await selectors.register("pageOnly",()=>({
            queryAll(root,selector){return window.marker===37?root.querySelectorAll(selector):[]}
        }))
        await selectors.register("isolated",()=>({
            queryAll(root,selector){return window.marker===undefined?root.querySelectorAll(selector):[]}
        }),{contentScript:true})
        await selectors.register("file",{path:"probe-selector.js"})
        await selectors.register("changing",{content:'{queryAll(root,q){const a=root.querySelectorAll(q);queueMicrotask(()=>a[0].textContent="changed");return a}}'})
        let errors=0
        for(const name of ["css","x y","key","_react"]){
            try{await selectors.register(name,make)}catch(e){errors++}
        }
        const ctx=await browser.newContext({baseURL:page.url()})
        const p=await ctx.newPage("/select")
        await p.setContent('<main><button data-a="a">Pay</button><button data-b="b">Cancel</button></main><p>original</p><iframe srcdoc="<button>More</button>"></iframe>')
        await p.evaluate(key=>{
            window.marker=37
            const button=document.querySelector("button")
            button.dataset.key=key
            button.onclick=()=>document.querySelector("main").dataset.chosen="ok"
        },txt)
        selectors.setTestIdAttribute("data-a, data-b")
        await expect(p.getByTestId(/[ab]/)).toHaveCount(2)
        // Strings crossing a tool boundary retain quoted separators,
        // engine prefixes and positional steps without evaluating source.
        await p.evaluate(()=>{
            document.querySelector("p").dataset.note="a >> b"
            const host=document.body.appendChild(document.createElement("aside"))
            host.attachShadow({mode:"open"}).innerHTML="<em>nested</em>"
        })
        expect((await p.content()).includes("<em>nested</em>")).toBe(false)
        expect(await p.content({includeShadow:true})).toContain('<template shadowrootmode="open"><em>nested</em></template>')
        await expect(p.locator('css=main >> role=button[name="Cancel"]')).toHaveCount(1)
        await expect(p.locator('main >> button >> nth=0')).toHaveText("Pay")
        await expect(p.locator('main >> text=/canCel/i')).toHaveCount(1)
        await expect(p.locator('[data-note="a >> b"]')).toHaveText("original")
        await expect(p.locator("aside >> em")).toHaveCount(1)
        await expect(p.locator("aside >> css:light=em")).toHaveCount(0)
        const button=p.locator("key="+txt)
        await button.click()
        await expect(p.locator("main").filter({has:button})).toHaveAttribute("data-chosen","ok")
        await expect(p.locator("pageOnly=button").and(button)).toHaveText("Pay")
        await expect(p.locator("isolated=main").getByText("Cancel")).toHaveCount(1)
        await expect(p.locator("isolated=button")).toHaveText(["Pay","Cancel"])
        expect(await p.locator("isolated=button").evaluateAll((buttons,n)=>buttons[n].textContent,1)).toBe("Cancel")
        await expect(p.frameLocator("file=iframe").locator("file=button")).toHaveText("More")
        await expect(p.locator("file=main").locator("file=button")).toHaveCount(2)
        expect(await p.locator("changing=p").textContent()).toBe("original")
        await expect(p.locator("p")).toHaveText("changed")
        await selectors.register("counter",()=>{
            let n=0
            return {queryAll(root,selector){return root.querySelectorAll(selector).item(n++)?[root.querySelectorAll(selector).item(n-1)]:[]}}
        })
        const labels=await p.locator("counter=button").textContent()
        const next=await p.locator("counter=button").textContent()
        await selectors.register("late-name",()=>({queryAll(root,q){return root.querySelectorAll(q)}}))
        await selectors.register("late-isolated",()=>({
            queryAll(root,q){return window.marker===undefined?root.querySelectorAll(q):[]}
        }),{contentScript:true})
        await expect(p.locator("late-isolated=button").first()).toHaveText("Pay")
        const many=await p.locator("late-name=button").elementHandles()
        expect(many.length).toBe(2)
        expect(await many[1].textContent()).toBe("Cancel")
        await expect(p.frameLocator("late-name=iframe").locator("late-name=button")).toHaveText("More")
        const captured=await p.locator("late-name=button").first().screenshot({mask:[p.locator("late-name=button")]})
        const rgb=await p.evaluate(async data=>{
            const img=new Image()
            img.src="data:image/png;base64,"+data
            await img.decode()
            const ctx=document.createElement("canvas").getContext("2d")
            ctx.drawImage(img,0,0)
            return Array.from(ctx.getImageData(5,5,1,1).data)
        },captured.toBase64())
        expect(rgb).toEqual([255,0,255,255])
        // A nested CSS predicate sees the current scope. Text in a
        // shadow tree participates in containers and text filters, but
        // a quoted legacy matcher sees only contiguous direct text.
        await p.setContent('<main><article><button>Order <i>one</i></button></article>'+
            '<article id="123"><button hidden>Order two</button></article><aside></aside><strong id="later">extra</strong>'+
            '<footer data-x="a ( > , )">More<!-- split --> info</footer></main>'+
            '<style>.box{position:absolute;top:20px;width:20px;height:20px}</style>'+
            '<div id="base" class="box" style="left:20px"></div>'+
            '<div id="far" class="box" style="left:120px"></div>'+
            '<div id="near" class="box" style="left:50px"></div>')
        await p.evaluate(()=>document.querySelector("aside").attachShadow({mode:"open"}).innerHTML='<strong id="first">nested</strong>')
        const ids=selector=>p.locator(selector).evaluateAll(nodes=>nodes.map(n=>n.id))
        expect(await ids("#\\31 23/* a , b */:has(button)")).toEqual(["123"])
        expect(await ids("article >> :scope + :is(article)")).toEqual(["123"])
        expect(await ids("strong:visible")).toEqual(["later","first"])
        expect(await ids("#later, #first")).toEqual(["first","later"])
        expect(await ids("aside > strong:text-is('nested')")).toEqual(["first"])
        expect(await ids(":light(aside strong)")).toEqual([])
        expect(await ids(".box:right-of(#base)")).toEqual(["near","far"])
        expect(await ids(".box:near(#base, 15)")).toEqual(["near"])
        await expect(p.locator('article:has(> button:visible) + :is(article, aside)')).toHaveText("Order two")
        await expect(p.locator('article >> :scope > button >> xpath=//i')).toHaveText("one")
        await expect(p.locator('article >> xpath=//button')).toHaveCount(2)
        await expect(p.locator('*css=article >> :text("one")')).toHaveText("Order one")
        await expect(p.locator(':nth-match(button, 2)')).toHaveText("Order two")
        await expect(p.locator('button:text-matches("^order .ne$", "i")')).toHaveCount(1)
        await expect(p.locator('aside:has-text("NESTED")').filter({hasText:/nested/})).toHaveCount(1)
        await expect(p.locator('footer[data-x="a ( > , )"]:text-is("More info")')).toHaveCount(1)
        await expect(p.locator('text="Order"')).toHaveText("Order one")
        await expect(p.locator('"Order one"')).toHaveCount(0)
        await expect(p.getByText("Order one",{exact:true})).toHaveCount(1)
        await p.goto("/next")
        await p.setContent("<button>Again</button>")
        const final=await p.locator("counter=button").textContent({timeout:500})
        await ctx.close()
        await page.bringToFront()
        return [errors,labels,next,final]
    }"""
    # A registered script can exceed the length limit of a locator.
    source="/*"+("x"*70_000)+"*/() => ({queryAll(root,s){return root.querySelectorAll(s)}});"
    (root/"probe-selector.js").write_text(source,encoding="utf-8")
    row=cli("run-code",code,"--browser-root=.")
    assert row["result"]==[4,"Pay","Cancel","Again"],row
    cli("run-code",code,fail=True)
    cli("run-code","async page=>page.locator('file=button').count()",fail=True)
    # The existing page has already been queried. Each new run must
    # still be able to register a fresh factory with the same spelling.
    fresh=r"""async page=>{
        await selectors.register("again",()=>{
            let used=false
            return {queryAll(root,q){if(used)return [];used=true;return root.querySelectorAll(q)}}
        },{contentScript:true})
        const items=page.locator("again=body")
        return [await items.count(),await items.count()]
    }"""
    for _ in range(2):
        assert cli("run-code",fresh)["result"]==[1,0]
    print("Registered selector worlds, state, frame scope, atomic reads, IDs and file authorization passed.")


def check_aria_snapshots(cli):
    """Compare portable trees in both formats and resolve references through padded cross-origin frames."""
    view=cli("aria-snapshot-json","button","--mode=ai","--boxes")["result"]
    assert view[0]["name"]=="Submit" and view[0]["box"]["width"]>0,view
    assert cli("aria-snapshot",view[0]["ref"])["result"]=='- button "Submit"'
    r=cli("run-code",r"""async page=>{
        const p=await page.context().newPage("/aria")
        await p.setContent('<h1>Books 27</h1><ul aria-label="Items"><li>Red</li><li>27</li><li>Blue</li></ul><p>Hello <a href="/go/">world</a> again</p>'+
            '<input type="checkbox" checked required title="Read"><button disabled>Stop</button><button></button>'+
            '<input placeholder="Enter" aria-invalid="Grammar" aria-label="Email" value="me"><div hidden>Secret</div><input type=password value="sensitive">')
        const check=expect.configure({timeout:1200})
        const list=p.locator("ul")
        const yaml=await list.ariaSnapshot()
        expect(yaml).toBe('- list "Items":\n  - listitem: Red\n  - listitem: "27"\n  - listitem: Blue')
        const tree=await p.ariaSnapshotJSON()
        expect(tree[0]).toEqual({role:"heading",name:"Books 27",level:1})
        expect(tree[1].children).toEqual([{role:"listitem",text:"Red"},{role:"listitem",text:"27"},{role:"listitem",text:"Blue"}])
        expect(tree[2].children).toEqual(["Hello",{role:"link",name:"world",url:"/go/"},"again"])
        expect(await list.ariaSnapshotJSON({depth:0})).toEqual([{role:"list",name:"Items"}])
        expect(await p.getByAriaSnapshot(yaml).count()).toBe(1)
        expect(await list.getByAriaSnapshot('- listitem: /Bl.*/').innerText()).toBe("Blue")
        expect(await p.locator('aria-template={"kind":"role","role":"heading","level":1}').innerText()).toBe("Books 27")
        expect(await list.filter({has:p.getByAriaSnapshot('- listitem: Red')}).count()).toBe(1)
        await p.evaluate(()=>document.body.insertAdjacentHTML("beforeend",
            '<p>2026-01-12</p><p>0x10</p><p>+12</p><p>NULL</p><p>/pattern/</p><div role="!invalid BUTTON">Safe: #1</div>'))
        const doc=await p.ariaSnapshot()
        for(const word of ["2026-01-12","0x10","+12","NULL","/pattern/"])expect(doc).toContain(JSON.stringify(word))
        expect(doc).toContain('button "Safe: #1"')
        expect(doc).not.toContain("Secret")
        expect(doc).not.toContain("sensitive")
        await check(p).toMatchAriaSnapshot(doc)
        await check(p).toMatchAriaSnapshot('- heading /Books \\d+/ [level=1]\n- list:\n  - listitem: Red\n  - listitem: /Bl.*/')
        await check(p).toMatchAriaSnapshot('- link "world":\n  - /url: "/go/"')
        await check(list).not.toMatchAriaSnapshot('- list:\n  - /children: equal\n  - listitem: Red\n  - listitem: Blue')
        await check(list).not.toMatchAriaSnapshot('- /children: deep-equal\n- list')
        await check(list).toMatchAriaSnapshot('- /children: deep-equal\n- list:\n  - /children: contain')
        await check(p).toMatchAriaSnapshot('- checkbox [checked] [required=true]\n- button [disabled]\n- textbox "Email" [invalid=grammar]:\n  - /placeholder: /Ent.*/')
        await check(p.locator("button").last()).toMatchAriaSnapshot('- button ""')
        await check(p.locator("button").first()).not.toMatchAriaSnapshot('- button ""')
        await p.getByRole("textbox",{name:"Email"}).focus()
        await check(p).toMatchAriaSnapshot('- textbox "Email" [active]')
        let invalid=0
        for(const pattern of ["- button [checked=4]","not yaml","- link:\n  - /ulr: go"]){
            try{await check(p).toMatchAriaSnapshot(pattern)}catch(e){if(e.message.includes("ARIA template line"))invalid++}
        }
        await p.evaluate(()=>setTimeout(()=>document.body.insertAdjacentHTML("beforeend","<article><h2>Ready</h2></article>"),90))
        await check(p.locator("article")).toMatchAriaSnapshot('- heading "Ready"')
        await p.setContent('<div role="button" aria-invalid=true>Login <input type=password value="test-password"></div>'+
            '<div role=button>Verify <input autocomplete=one-time-code value="private-value"></div>'+
            '<h2>Left<br>Right</h2><figure><figcaption>Diagram</figcaption></figure>')
        const safe=await p.ariaSnapshot()
        expect(safe).toContain('button "Login"')
        expect(safe).toContain('heading "Left Right" [level=2]')
        expect(safe).toContain('figure "Diagram"')
        expect(safe).not.toContain("[invalid]")
        for(const snapshot of [safe,await p.ariaSnapshot({mode:"ai"})]){
            expect(snapshot).not.toContain("test-password")
            expect(snapshot).not.toContain("private-value")
        }
        await p.setContent('<button><span>Click</span> <b>here</b></button><button aria-hidden=true>Decorative</button>'+
            '<div role="button"></div><span onclick="this.textContent=1" style="cursor:pointer">More</span>')
        const ai=await p.ariaSnapshotJSON({mode:"ai"})
        const [normal,decorative,empty,more]=ai[0].children
        expect(normal.name).toBe("Click here")
        expect(normal.children).toBeUndefined()
        expect(decorative.ariaHidden).toBe(true)
        expect(decorative.ref).toMatch(/^e\d+$/)
        expect(empty.ref).toBeUndefined()
        expect(more.cursor).toBe("pointer")
        expect(await p.ariaSnapshot({mode:"ai"})).toContain("button [aria-hidden] [ref=")
        await check(p).toMatchAriaSnapshot("- button [aria-hidden]: Decorative")
        await p.getByRef(more.ref).click()
        await check(p.locator("span").last()).toHaveText("1")
        await p.close()
        await page.bringToFront()
        return invalid
    }""")["result"]
    assert r==3,r
    print("ARIA JSON and YAML, escaping, subtree order, states, regex and retry passed.")

    result=cli("run-code",r"""async page=>{
        const p=await page.context().newPage("/aria-frames")
        const other=(await p.evaluate(()=>location.origin)).replace("127.0.0.1","localhost")
        await p.setContent('<h1>Top</h1><iframe style="position:absolute;left:100px;top:150px;border:4px solid;padding:9px;width:300px;height:200px" src="'+other+'/child"></iframe>')
        const outer=p.frameLocator("iframe")
        await outer.getByRole("button").waitFor()
        await outer.locator("body").evaluate(body=>{
            body.innerHTML='<button id=one style="position:absolute;left:8px;top:9px;width:65px;height:30px">Child</button>'+
                '<iframe style="position:absolute;left:30px;top:50px;border:3px solid;padding:5px;width:200px;height:80px" srcdoc="<button style=\'position:absolute;left:15px;top:8px;width:90px;height:32px;cursor:pointer\' onclick=\'this.textContent=123\'>Nested</button>"></iframe>'
        })
        const nested=outer.frameLocator("iframe").locator("button")
        await nested.waitFor({timeout:2500})
        const tree=await p.ariaSnapshotJSON({mode:"ai",boxes:true})
        function find(nodes,name){
            for(const item of nodes){
                if(item.name===name)return item
                const match=find(item.children||[],name)
                if(match)return match
            }
        }
        const first=find(tree,"Child"),inside=find(tree,"Nested")
        expect(first.box).toEqual({x:121,y:172,width:65,height:30})
        expect(inside.box).toEqual({x:166,y:229,width:90,height:32})
        expect(inside.cursor).toBe("pointer")
        expect(inside.ref).toMatch(/^f\d+e\d+$/)
        const selected=p.getByRef(inside.ref)
        const portable=await selected.normalize()
        expect(portable.toString()).toContain("contentFrame().locator('iframe').contentFrame().getByRole('button'")
        expect(await portable.textContent()).toBe("Nested")
        expect((await selected.ariaSnapshotJSON({boxes:true}))[0].box).toEqual(inside.box)
        expect(find(await p.ariaSnapshotJSON({mode:"ai"}),"Nested").ref).toBe(inside.ref)
        expect(await p.ariaSnapshot({mode:"ai",depth:1})).not.toContain("Nested")
        expect(await p.ariaSnapshot()).not.toContain("Child")
        let rejected=0
        try{await page.getByRef(inside.ref).count()}catch(e){rejected++}
        await selected.click({timeout:2000})
        expect(await nested.textContent()).toBe("123")
        // The outer frame rotates both the child viewport and the
        // direction of the nested frame's border and padding.
        await p.locator("iframe").evaluate(el=>el.style.transform="rotate(90deg)")
        const rotated=await nested.boundingBox()
        expect(Math.round(rotated.width)).toBe(32)
        expect(Math.round(rotated.height)).toBe(90)
        await nested.evaluate(el=>el.textContent="again")
        await nested.click()
        expect(await nested.textContent()).toBe("123")
        // Checking the action receipt alone would miss a successful
        // click on the background of the same projected frame.
        await p.locator("iframe").evaluate(el=>el.style.transform="perspective(420px) rotateY(-43deg)")
        await nested.evaluate(el=>el.textContent="again")
        await nested.click()
        expect(await nested.textContent()).toBe("123")
        await nested.evaluate(el=>el.replaceWith(el.cloneNode(true)))
        try{await selected.click({timeout:400})}catch(e){rejected++}
        await p.goto("/fresh")
        try{await p.getByRef(first.ref).count()}catch(e){rejected++}
        await p.close()
        await page.bringToFront()
        return rejected
    }""")["result"]
    assert result==3,result
    print("AI snapshot frame offsets, stable references, cross-origin input and stale node rejection passed.")


def check_screenshots(cli, root, engine):
    """Decode byte results in a live browser and check surface geometry, pixel masks and restoration."""
    reader=r"""    async function pixels(bytes){
            expect(bytes).toBeInstanceOf(Uint8Array)
            return await p.evaluate(async b=>{
                const img=new Image()
                img.src="data:image/png;base64,"+b
                await img.decode()
                const c=document.createElement("canvas")
                c.width=img.width;c.height=img.height
                const ctx=c.getContext("2d")
                ctx.drawImage(img,0,0)
                return [img.width,img.height,...[3,29,75].map(x=>Array.from(ctx.getImageData(x,3,1,1).data))]
            },bytes.toBase64())
        }"""
    r=cli("run-code",r"""async page=>{
        const p=await page.context().newPage("/image")
        await p.setContent('<style>*{margin:0}body{height:900px}#tile{position:absolute;left:30px;top:60px;width:100px;height:50px;background:red}#tile i{display:block;width:20px;height:15px;background:blue}</style><div id=tile><i></i></div>')
        const tile=p.locator("#tile")
    """ + reader + r"""
        const plain=await pixels(await tile.screenshot())
        const mask=await pixels(await tile.screenshot({mask:[p.locator("i")],style:"#tile{background:lime!important}",maskColor:"rgb(21,34,56)"}))
        const after=await pixels(await tile.screenshot({type:"webp"}))
        const jpg=await pixels(await tile.screenshot({type:"jpeg",quality:90,mask:[tile]}))
        const clip=await pixels(await p.screenshot({clip:{x:30,y:60,width:100,height:50},mask:[p.locator("i")]}))
        await p.evaluate(()=>scrollTo(0,200))
        const full=await pixels(await p.screenshot({fullPage:true,clip:{x:30,y:60,width:100,height:50}}))
        const view=await pixels(await p.screenshot({clip:{x:30,y:60,width:100,height:50}}))
        await p.close()
        await page.bringToFront()
        return {plain,mask,after,jpg,clip,full,view}
    }""")["result"]
    blue,red=[0,0,255,255],[255,0,0,255]
    pink,green=[255,0,255,255],[0,255,0,255]
    assert r["plain"]==r["after"]==r["full"]==[100,50,blue,red,red],r
    assert r["mask"]==[100,50,[21,34,56,255],green,green],r
    assert r["clip"]==[100,50,pink,red,red],r
    assert r["view"]==[100,50]+[[255]*4]*3,r
    assert r["jpg"][:2]==[100,50] and all(abs(a-b)<=4 for pixel in r["jpg"][2:] for a,b in zip(pixel,pink)),r
    print("Script screenshot bytes, masks, viewport and document clips, lossless WebP and JPEG passed.")

    r=cli("run-code",r"""async page=>{
        const p=await page.context().newPage("/capture-extra")
        const other=(await p.evaluate(()=>location.origin)).replace("127.0.0.1","localhost")
        await p.setContent('<style>*{margin:0}#host{position:absolute;top:10px;left:30px}</style><div id=host></div>'+
            '<iframe style="position:absolute;left:100px;top:150px;border:4px solid;padding:9px;width:300px;height:200px" src="'+other+'/child"></iframe>')
        const child=p.frameLocator("iframe")
        await child.locator("button").waitFor()
        await child.locator("body").evaluate(b=>{
            b.innerHTML='<div id=target style="position:absolute;left:8px;top:9px;width:100px;height:50px;background:red"><div id=private style="height:20px;width:20px;background:blue"></div></div>'
        })
        await p.evaluate(()=>{
            const root=document.querySelector("#host").attachShadow({mode:"open"})
            root.innerHTML='<div id=shadow style="width:100px;height:50px;background:lime"><input></div>'
            root.querySelector("input").style.display="none"
        })
    """ + reader + r"""
        const el=child.locator("#target")
        const opts={mask:[child.locator("#private")],style:"#target,#shadow{background:yellow!important}"}
        const masked=await pixels(await el.screenshot(opts))
        const viewport=await pixels(await p.screenshot({...opts,clip:{x:121,y:172,width:100,height:50}}))
        const shadow=await pixels(await p.locator("#shadow").screenshot(opts))
        const after=await pixels(await p.locator("#shadow").screenshot())
        let errors=[]
        for(const options of [{mask:[page.locator("i")]},{mask:[el],maskColor:"oops"},{animations:"stop"},{quality:80},{type:"jpeg",quality:150},
                {caret:"off"},{clip:{x:12000,y:0,width:10,height:10}},{scale:"physical"}]){
            try{await p.screenshot(options)}catch(e){errors.push(e.message)}
        }
        try{await p.locator("#hidden").screenshot({timeout:220,style:"#shadow{background:red!important}"})}catch(e){errors.push(e.message)}
        const restored=await p.evaluate(()=>[document.adoptedStyleSheets.length,document.querySelector("#host").shadowRoot.adoptedStyleSheets.length])
        let alpha
        try{alpha=await pixels(await p.screenshot({clip:{x:10,y:80,width:100,height:50},omitBackground:true}))}catch(e){alpha=e.message}
        await p.close()
        await page.bringToFront()
        return {masked,viewport,shadow,after,restored,errors,alpha}
    }""")["result"]
    yellow=[255,255,0,255]
    assert r["masked"]==r["viewport"]==[100,50,pink,yellow,yellow],r
    assert r["shadow"]==[100,50]+[yellow]*3 and r["after"]==[100,50]+[green]*3,r
    assert len(r["errors"])==9 and r["restored"]==[0,0],r
    if engine=="firefox":
        assert "Firefox" in r["alpha"],r
    else:
        assert r["alpha"]==[100,50]+[[0]*4]*3,r
    print("Cross-origin masks, shadow-root styles, transparency and restoration on errors passed.")

    assets=root/"capture-files"
    assets.mkdir()
    (assets/"part1.css").write_text("#target{background:red!important}")
    (assets/"part2.css").write_text("#target{background:blue!important}")
    cli("run-code",'async page=>page.screenshot({stylePath:"part1.css"})',fail=True)
    cli("run-code",'async page=>page.screenshot({stylePath:"../browser.json"})',"--browser-root=capture-files",fail=True)
    r=cli("run-code",r"""async page=>{
        const ctx=await browser.newContext({viewport:{width:440,height:240},deviceScaleFactor:2})
        const p=await ctx.newPage()
        await p.setContent('<style>*{margin:0}#target{background:lime;width:100px;height:50px}</style><div id=target></div><input>')
    """ + reader + r"""
        const el=p.locator("#target")
        const bytes=await el.screenshot({stylePath:["part1.css","part2.css"],path:"save.png"})
        const device=await pixels(bytes)
        const css=await pixels(await el.screenshot({scale:"css"}))
        const jpeg=await el.screenshot({path:"cap.jpg"})
        let duplicate=false
        try{await el.screenshot({path:"save.png"})}catch(e){duplicate=true}
        await p.evaluate(()=>{
            const t=document.getElementById("target")
            window.finite=t.animate([{background:"yellow"},{background:"red"}],{duration:120000,fill:"forwards"})
            window.forever=t.animate([{opacity:0.2},{opacity:0.5}],{duration:120000,iterations:Infinity})
        })
        const frozen=await pixels(await el.screenshot({scale:"css",animations:"disabled"}))
        const states=await p.evaluate(()=>[finite.playState,forever.playState,document.adoptedStyleSheets.length])
        const output={device,css,duplicate,jpeg:jpeg[0],frozen,states}
        if(args.pdf){
            const pdf=await p.pdf({path:"paper.pdf",width:"2in",height:"25.4mm",margin:{top:"1px",bottom:2},printBackground:true,tagged:true,outline:true})
            output.pdf=Array.from(pdf.slice(0,4))
        }
        await ctx.close()
        await page.bringToFront()
        return output
    }""","--browser-root=capture-files","--arg="+json.dumps({"pdf":engine=="chromium"}))["result"]
    assert r["device"]==[200,100]+[blue]*3 and r["css"]==[100,50]+[green]*3,r
    assert r["frozen"]==[100,50]+[red]*3 and r["states"]==["finished","running",0],r
    assert r["duplicate"] and r["jpeg"]==255 and (assets/"cap.jpg").read_bytes().startswith(b"\xff\xd8"),r
    png=(assets/"save.png").read_bytes()
    assert png[:8]==b"\x89PNG\r\n\x1a\n" and int.from_bytes(png[16:20],"big")==200
    if engine=="chromium":
        assert r["pdf"]==[37,80,68,70],r
        assert b"/MediaBox [0 0 144 72]" in (assets/"paper.pdf").read_bytes()
        cli("pdf","--format=invalid","--base64",fail=True)
        pdf=cli("pdf","--width=2in","--height=25.4mm","--margin={\"top\":\"1px\"}","--base64")["result"]
        assert b"/MediaBox [0 0 144 72]" in base64.b64decode(pdf["base64"])
    print("CSS and device scales, finite and infinite animations, style files and artifact publishing passed.")


def check_image_expectations(cli,root,folder):
    """Use explicit bytes for an in-memory comparison. File baselines stay with the host."""
    (root/folder).mkdir()
    (root/folder/"reset.css").write_text("button { background: red !important }")
    receipt=cli("run-code",r"""async page=>{
        const p=await page.context().newPage()
        try{
            await p.setContent('<button style="background:red; border:none;width:80px;height:40px"></button><iframe srcdoc="<i style=display:block;background:green;width:50px;height:42px></i>"></iframe>')
            const x=p.locator("button")
            // The first Windows WebKit capture can consume five seconds,
            // even against an independent official server.
            const opts={timeout:10000}
            const first=await x.expectScreenshot(opts)
            if(!first.passed||!first.actual)throw Error(JSON.stringify(first))
            const expected=first.actual
            const same=await x.expectScreenshot({...opts,expected})
            const nested=p.frameLocator("iframe").locator("i")
            const layer=await nested.expectScreenshot({...opts,mask:[nested]})
            await x.evaluate(el=>el.style.background="blue")
            const different=await x.expectScreenshot({...opts,expected})
            const negative=await x.expectScreenshot({...opts,expected,isNot:true})
            const restyled=await x.expectScreenshot({...opts,expected,stylePath:"reset.css"})
            const full=await p.expectScreenshot({...opts,fullPage:true,mask:[x,nested]})
            const png=bytes=>bytes instanceof Uint8Array && bytes[0]===137 && bytes[1]===80
            const problems=[]
            try{await expect(x).toHaveScreenshot("local.png",opts)}catch(e){problems.push(e.message)}
            await expect(x).toHaveScreenshot("local.png",opts)
            try{await x.expectScreenshot({expected:"local.png"})}catch(e){problems.push(e.message)}
            return [png(expected),same.passed,png(layer.actual),different.passed,
                png(different.actual),png(different.diff),different.message,different.log.length,
                negative.passed,restyled.passed,png(full.actual),problems]
        }finally{await p.close();await page.bringToFront()}
    }""","--browser-root="+folder)["result"]
    assert receipt[:6]==[True,True,True,False,True,True] and receipt[6] and receipt[7]>0,receipt
    assert receipt[8:11]==[True,True,True] and len(receipt[-1])==2,receipt
    assert "was missing" in receipt[-1][0] and "bytes" in receipt[-1][1],receipt
    assert (root/folder/"local.png").read_bytes().startswith(b"\x89PNG")
    print("In-memory comparison, local baseline, nested masks and styles passed.")


def check_file_assertions(cli, root):
    """Compare actual output in the approved root and preserve prior files on every failure."""
    check_image_expectations(cli, root, "native-shots")
    folder=root/"snapshots"
    folder.mkdir()
    (folder/"abc.txt").write_text("abc")
    (folder/"raw.bin").write_bytes(bytes([0,255,55,127]))
    (folder/"aria.aria.yml").write_text('- heading /Cart \\d+/\n- button "Pay"')
    opts=["--browser-root=snapshots"]
    r=cli("run-code",r"""async page=>{
        const errors=[]
        expect("abc").toMatchSnapshot("abc.txt")
        try{expect("xyz").toMatchSnapshot("abc.txt")}catch(e){errors.push(e.message)}
        expect("xyz").not.toMatchSnapshot({name:"abc.txt"})
        expect(new Uint8Array([0,255,55,127])).toMatchSnapshot("raw.bin")
        try{expect("new").toMatchSnapshot(["nested","new.txt"])}catch(e){errors.push(e.message)}
        expect("new").toMatchSnapshot(["nested","new.txt"])
        const p=await page.context().newPage("/snap")
        await p.setContent('<h1>Cart 4</h1><button>Pay</button><div style="background:#fff;position:absolute;left:0;top:150px;width:100px;height:50px"><i style="display:block;width:10px;height:10px"></i></div>')
        const check=expect.configure({timeout:2500})
        await check(p).toMatchAriaSnapshot({name:"aria.aria.yml"})
        try{await check(p.locator("button")).toMatchAriaSnapshot({name:"missing.aria.yml"})}catch(e){errors.push(e.message)}
        await check(p.locator("button")).toMatchAriaSnapshot({name:"missing.aria.yml"})
        const box=p.locator("div")
        try{await check(box).toHaveScreenshot("box.png")}catch(e){errors.push(e.message)}
        if(!errors.at(-1)?.includes("box.png was missing. Created"))throw new Error("First box capture: "+JSON.stringify(errors))
        await check(box).toHaveScreenshot("box.png")
        const actual=await box.screenshot()
        expect(actual).toMatchSnapshot("box.png")
        await box.evaluate(el=>el.style.background="rgb(245,245,245)")
        await check(box).toHaveScreenshot("box.png")
        await check(box).not.toHaveScreenshot("box.png",{_comparator:"ssim-cie94"})
        expect(await box.screenshot()).not.toMatchSnapshot("box.png",{_comparator:"ssim-cie94"})
        await box.evaluate(el=>el.style.background="white")
        await box.locator("i").evaluate(el=>el.style.background="black")
        await check(box).not.toHaveScreenshot("box.png")
        await check(box).toHaveScreenshot("box.png",{maxDiffPixels:100,maxDiffPixelRatio:0.02})
        try{await check(box).toHaveScreenshot("box.png",{maxDiffPixels:100,maxDiffPixelRatio:0.019,timeout:950})}catch(e){errors.push(e.message)}
        await p.close()
        await page.bringToFront()
        return errors
    }""",*opts)["result"]
    assert len(r)==5 and "at byte 0" in r[0] and all("was missing" in line for line in r[1:4]),r
    assert "100 pixels" in r[-1] and "0.02" in r[-1],r
    assert (folder/"abc.txt").read_text()=="abc" and (folder/"nested/new.txt").read_bytes()==b"new"
    assert (folder/"missing.aria.yml").read_text()=='- button "Pay"'
    for suffix in ["actual","diff"]:
        artifacts=list(folder.glob("box-*-"+suffix+".png"))
        assert len(artifacts)==1 and artifacts[0].read_bytes().startswith(b"\x89PNG"),artifacts
    # An unstable first run can emit evidence but must not leave a
    # baseline for subsequent workers to accept by accident.
    changing=cli("run-code",r"""async page=>{
        const p=await page.context().newPage("/snap")
        try{
            await p.setContent('<canvas width=160 height=40></canvas>')
            await p.evaluate(()=>{
                const g=document.querySelector("canvas").getContext("2d")
                let n=0
                const draw=()=>{
                    n++
                    for(let i=0;i<16;i++){
                        g.fillStyle=n&(1<<i)?"white":"black"
                        g.fillRect(i*10,0,10,40)
                    }
                    requestAnimationFrame(draw)
                }
                draw()
            })
            try{await expect(p.locator("canvas")).toHaveScreenshot("changing.png",{timeout:1350})}
            catch(e){return e.message}
            throw Error("changing canvas appeared stable")
        }finally{await p.close();await page.bringToFront()}
    }""",*opts)["result"]
    assert "did not stabilize" in changing and not (folder/"changing.png").exists(),changing
    for kind in ["actual","previous","diff"]:
        output,=folder.glob("changing-*-"+kind+".png")
        assert output.name in changing and output.read_bytes().startswith(b"\x89PNG"),changing
    print("Synchronous text and binary matches, ARIA files, screenshot tolerance and failure artifacts passed.")

    d=root/"baselines"
    d.mkdir()
    opts=["--browser-root=baselines"]
    (d/"reference.txt").write_text("keep",encoding="utf8")
    (d/"1.css").write_text("#square{background:lime!important}")
    cli('expect("ok").toMatchSnapshot("new.txt")',entry="run",fail=True)
    cli('expect("ok").toMatchSnapshot("../bad.txt")',*opts,entry="run",fail=True)
    cli('expect("ok").not.toMatchSnapshot("absent.txt")',*opts,entry="run",fail=True)
    cli('expect("ok").toMatchSnapshot({name:"none.txt",updateSnapshots:"none"})',*opts,entry="run",fail=True)
    cli('expect.soft("no").toMatchSnapshot("reference.txt");return 42',*opts,entry="run",fail=True)
    assert not any((d/n).exists() for n in ["new.txt","absent.txt","none.txt"]) and not (root/"bad.txt").exists()
    assert (d/"reference.txt").read_text()=="keep"
    r=cli(r"""
        const errors=[]
        const check=expect.configure({snapshotDir:"generated"})
        for(const v of ["hello",new Uint8Array(200000)]){
            try{check(v).toMatchSnapshot()}catch(e){errors.push(e.message)}
        }
        expect("hello").toMatchSnapshot(["generated","snapshot-1.txt"])
        expect(new Uint8Array(200000)).toMatchSnapshot(["generated","snapshot-2.bin"])
        return errors
    """,*opts,entry="run",owner="no-browser")["result"]
    assert len(r)==2 and (d/"generated/snapshot-2.bin").stat().st_size==200000
    r=cli("run-code",r"""async page=>{
        const p=await page.context().newPage("/snap")
        await p.setContent('<h1>Heading</h1><div id=square style="position:absolute;left:0;top:50px;width:100px;height:50px;background:red"></div>')
        const opts={clip:{x:0,y:50,width:100,height:50},stylePath:"1.css"}
        const check=expect.configure({timeout:1700})
        const errors=[]
        try{await check(p).toHaveScreenshot({name:"square.webp",...opts})}catch(e){errors.push(e.message)}
        // Only the expected missing-baseline result confirms the file
        // exists. Preserve a first-capture error before comparing again.
        if(!errors[0]?.includes("was missing. Created"))throw new Error("First capture: "+JSON.stringify(errors))
        await check(p).toHaveScreenshot("square.webp",opts)
        const square=p.locator("#square")
        // Finish changing within the first polling interval. Two
        // consecutive equal but incorrect frames are a stable mismatch.
        await square.evaluate(el=>setTimeout(()=>el.style.background="lime",75))
        await check(square).toHaveScreenshot(["square.webp"])
        const current=await square.screenshot()
        expect(current).toMatchSnapshot("square.webp")
        await check(p).not.toHaveScreenshot("square.webp",{...opts,mask:[square]})
        for(const invalid of [{name:"box.jpeg"},{threshold:-0.1},{maxDiffPixels:3.1},{maxDiffPixelRatio:2},{_comparator:"invalid"},{name:"../bad.png"}]){
            try{await check(square).toHaveScreenshot(invalid)}catch(e){errors.push(e.message)}
        }
        try{await check(p).toMatchAriaSnapshot()}catch(e){errors.push(e.message)}
        await check(p).toMatchAriaSnapshot({name:"snapshot-1.aria.yml"})
        await p.locator("h1").evaluate(el=>el.textContent="New")
        try{await check(p).toMatchAriaSnapshot({name:"snapshot-1.aria.yml",timeout:160})}catch(e){errors.push(e.message)}
        await check(p).not.toMatchAriaSnapshot({name:"snapshot-1.aria.yml"})
        await p.close()
        await page.bringToFront()
        return errors
    }""",*opts)["result"]
    assert len(r)==9 and "differs" in r[-1],r
    assert not (root/"bad.png").exists()
    assert (d/"square.webp").read_bytes()[8:12]==b"WEBP"
    assert (d/"snapshot-1.aria.yml").read_text()=='- heading "Heading" [level=1]'
    assert 'New' in next(d.glob("snapshot-1.aria-*-actual.yml")).read_text()
    print("Named and generated baselines, standalone bytes, retries, soft and negative matches and file scopes passed.")


def check_reusable_context(use):
    """A checkout can restore a blank tab, never a previous handle or login."""
    result=use("run-code",r"""async page=>{
        const base=new URL(page.url()).origin, options={name:"work",viewport:{width:712,height:455}}
        const old=await browser.newContextForReuse(options)
        const first=await old.newPage(base+"/first")
        await first.evaluate(()=>{localStorage.setItem("temporary","x");document.cookie="temp=test; path=/"})
        const blocked=await browser.newContextForReuse({name:"bad"}).then(()=>false,()=>true)
        const normal=await page.context().release().then(()=>false,()=>true)
        await browser._disconnectFromReusedContext("round 1")
        const next=await browser._newContextForReuse({...options,viewport:{width:700,height:455}})
        const blank=next.pages()[0]
        const data=[blocked,normal,old.isClosed(),first.isClosed(),old.pages().length,
            next.pages().length,blank?.url(),(await next.cookies()).length]
        await blank.goto(base+"/first")
        data.push(await blank.evaluate(()=>[innerWidth,localStorage.getItem("temporary"),document.cookie]))
        data.push(await old.cookies().then(()=>false,()=>true))
        await old.release()
        data.push(next.isClosed())
        await next.release()
        const last=await browser.newContextForReuse({...options,locale:"de-DE"})
        data.push(last.pages().length)
        await last.close()
        await page.bringToFront()
        return data
    }""")["result"]
    assert result==[True,True,True,True,0,1,"about:blank",0,[700,None,""],True,False,0],result
    print("Context reuse reset, retired handles and configuration change passed.")


def check_har_navigation(cli, origin, folder):
    """Follow both relative redirects without sending any hop to the server."""
    before=len(Page.visits)
    chain=[("/har/in","/har/via"),("/har/via","done"),("/har/done",None)]
    entries=[{"request":{"url":origin+src,"method":"GET","headers":[]},
              "response":{"status":302 if loc else 200,
                  "headers":[{"name":"Location","value":loc}] if loc else [{"name":"Content-Type","value":"text/html"}],
                  "content":{"text":"<title>END!</title>" if not loc else ""}}}
             for src,loc in chain]
    (folder/"chain.har").write_text(json.dumps({"log":{"entries":entries}}))
    result=cli("run-code",r"""async p=>{
        const base=new URL(p.url()).origin
        const q=await p.context().newPage()
        try{
            q.setDefaultTimeout(6000)
            await q.routeFromHAR("chain.har",{url:"**/har/**"})
            const res=await q.goto(base+"/har/in")
            const out=[res.status(),res.url(),q.url(),await q.title(),await q.evaluate(()=>document.baseURI)]
            await q.route("**/alias",r=>r.redirectNavigation(base+"/har/done"))
            await q.goto(base+"/alias")
            out.push(q.url(),await q.title())
            return out
        }finally{await q.close();await p.bringToFront()}
    }""","--browser-root="+folder.name)["result"]
    target=origin+"/har/done"
    assert result==[200,target,target,"END!",target,target,"END!"],(result,Page.visits[before:])
    assert not any(s.startswith("/har/") or s=="/alias" for s in Page.visits[before:]),Page.visits[before:]
    print("HAR navigation chain and explicit document redirect passed.")


def check_har_replay(cli, origin, tab, root):
    """Replay independent HTTP fixtures without sending a matching request to the origin."""
    check_reusable_context(cli)
    folder=root/"har-input"
    folder.mkdir()
    check_har_navigation(cli,origin,folder)
    def record(url, value, method="GET", post=None, headers=None, redirect=None):
        request={"url":origin+url,"method":method,"headers":headers or {}}
        if post is not None:
            request["postData"]=post
        return {"request":request,"response":{"status":302 if redirect else 200,
            "headers":{"location":redirect} if redirect else {"content-type":"text/plain"},
            "content":value if isinstance(value,dict) else {"text":value}}}
    entries=[
        record("/har/r","",redirect="/har/last"),
        record("/har/last","final"),
        record("/har/asset",{"_file":"payload.bin"},"POST",{"_file":"input.bin"}),
        record("/har/name","first",headers={"X-Pick":"1"}),
        record("/har/name","second",headers={"x-pick":"2"}),
        record("/har/form","posted","POST",{"text":'--abc\r\nContent-Disposition: form-data; name="value"\r\n\r\npayload\r\n--abc--\r\n'},
            {"Content-Type":"multipart/form-data; boundary=abc"}),
        record("/other","wrong")
    ]
    with zipfile.ZipFile(folder/"test.har.zip","w",zipfile.ZIP_DEFLATED) as z:
        z.writestr("recording.har",json.dumps({"log":{"entries":entries}}))
        z.writestr("input.bin",bytes([255,0,128]))
        z.writestr("payload.bin",bytes([0,127,255]))
    content=b"separate"
    name=hashlib.sha1(content).hexdigest()+".txt"
    (folder/name).write_bytes(content)
    (folder/"external.har").write_text(json.dumps({"log":{"entries":[record("/har/e",{"_file":name})]}}))
    (folder/"escape.har").write_text(json.dumps({"log":{"entries":[record("/har/e",{"_file":"../browser.json"})]}}))
    cli("route-from-har","har-input/escape.har",fail=True)
    cli("run-code",'async p=>p.routeFromHAR("test.har.zip")',fail=True)
    r=cli("run-code",r"""async p=>{
        const c=await browser.newContext()
        await c.routeFromHAR("test.har.zip",{url:/\/HAR\//i})
        const q=await c.newPage("/har-start")
        const data=await q.evaluate(async()=>{
            const get=async(path,opts)=>fetch("/har/"+path,opts).then(r=>r.text())
            const form=new FormData()
            form.append("value","payload")
            return [await get("r"),await get("name",{headers:{"x-pick":"1"}}),await get("name",{headers:{"X-Pick":"2"}}),
              Array.from(new Uint8Array(await fetch("/har/asset",{method:"POST",body:new Uint8Array([255,0,128])}).then(r=>r.arrayBuffer()))),
              await get("asset",{method:"POST",body:"wrong"}).catch(()=>"aborted"),
              await get("form",{method:"POST",body:form}).catch(()=>"failed")]
        })
        await q.route("**/rewrite",r=>r.fallback({url:r.request().url().replace("/rewrite","/har/name"),headers:{"X-Pick":"2"}}))
        data.push(await q.evaluate(()=>fetch("/rewrite").then(r=>r.text())))
        await c.unrouteAll()
        await q.routeFromHAR("external.har",{notFound:"fallback"})
        data.push(await q.evaluate(()=>fetch("/har/e").then(r=>r.text())))
        await c.close()
        return data
    }""","--browser-root=har-input")["result"]
    assert r==["final","first","second",[0,127,255],"aborted","posted","second","separate"],r
    cli("tab-select",tab)
    cli("route-from-har","har-input/test.har.zip","--pattern=**/har/**")
    assert cli("eval","fetch('/har/r').then(r=>r.text())")["result"]=="final"
    cli("unroute")
    assert not any(url.startswith("/har/") for url in Page.visits),Page.visits[-10:]
    print("ZIP and attached HAR replay, fallback, redirects, binary POST, multipart and headers passed.")


def check_har_recording(cli, tab, root):
    """Keep response bytes when a page, request journal or older disposable goes away."""
    folder=root/"recordings"
    folder.mkdir()
    opts=["--browser-root=recordings"]
    cli("run-code",'async p=>p.context().tracing.startHar("bad.har")',fail=True)
    r=cli("run-code",r"""async p=>{
        const c=await browser.newContext({recordHar:{path:"auto.har",urlFilter:"**/echo"}})
        const x=await browser.newContext()
        let errors=[]
        try{await c.tracing.startHar("invalid.zip",{content:"attach",resourcesDir:"d"})}catch(e){errors.push(e.message)}
        const capture=await c.tracing.startHar("ctx.har.zip",{urlFilter:/\/(first|echo|bytes|other|popup)$/i})
        try{await c.tracing.startHar("duplicate.har")}catch(e){errors.push(e.message)}
        await x.tracing.startHar("other.har",{mode:"minimal",content:"omit"})
        const a=await c.newPage("/first")
        const b=await c.newPage("/other")
        const d=await x.newPage("/else")
        await a.evaluate(()=>fetch("/echo",{method:"POST",body:"abc"}).then(r=>r.text()))
        await b.evaluate(()=>fetch("/bytes").then(r=>r.arrayBuffer()).then(a=>a.byteLength))
        await b._run("requests",{clear:true})
        await a.close()
        await b.close()
        await capture.dispose()
        await capture.dispose()
        await c.tracing.startHar("late.har",{urlFilter:"/bytes"})
        const f=await c.newPage("/fail")
        await f.evaluate(()=>fetch("/bytes").then(r=>r.arrayBuffer()).then(a=>a.byteLength))
        await c.tracing.stopHar()
        await c.close()
        await x.close()
        return errors
    }""",*opts)["result"]
    assert len(r)==2,r
    with zipfile.ZipFile(folder/"ctx.har.zip") as z:
        log=json.loads(z.read("har.har"))["log"]
        assert len(log["pages"])==2
        assert log["pages"][0]["title"]=="Local only",log["pages"]
        entries={r["request"]["url"].split("/")[-1]:r for r in log["entries"]}
        assert set(entries)=={"first","other","echo","bytes"},entries.keys()
        assert z.read(entries["bytes"]["response"]["content"]["_file"])==bytes(range(256))
        assert z.read(entries["echo"]["request"]["postData"]["_file"])==b"abc"
    def rows(name):
        return json.loads((folder/name).read_text(encoding="utf-8"))["log"]["entries"]
    assert len(rows("auto.har"))==1 and rows("auto.har")[0]["request"]["postData"]["text"]=="abc"
    assert len(rows("other.har"))==1 and "timings" not in rows("other.har")[0] and "text" not in rows("other.har")[0]["response"]["content"]
    assert len(rows("late.har"))==1
    cli("tab-select",tab)
    cli("har-start","--url-filter=**/bytes")
    cli("eval","fetch('/bytes').then(r=>r.arrayBuffer()).then(b=>b.byteLength)")
    cli("requests","--clear")
    cli("har-stop","test.har.zip")
    with zipfile.ZipFile(root/"test.har.zip") as z:
        log=json.loads(z.read("har.har"))["log"]
        assert len(log["entries"])==1 and z.read(log["entries"][0]["response"]["content"]["_file"])==bytes(range(256))
    print("Context HAR, separate recordings, closed pages and scoped disposal passed.")


def check_har_attachments(cli, tab, root):
    """Capture popup responses and persist reusable resources through the workspace."""
    folder=root/"har-sidecars"
    folder.mkdir()
    opts=["--browser-root=har-sidecars"]
    cli("run-code",r"""async page=>{
        const c=await browser.newContext()
        const h=await c.tracing.startHar("traffic.har",{content:"attach",resourcesDir:"resources"})
        const a=await c.newPage("/first")
        const opened=a.waitForEvent("popup",{timeout:5000})
        await a.evaluate(()=>{window.open("/popup")})
        const b=await opened
        if(!b.url().endsWith("/popup"))throw Error("unexpected initial popup URL")
        await b.waitForLoadState("load")
        await b.evaluate(()=>fetch("/bytes").then(r=>r.arrayBuffer()).then(x=>x.byteLength))
        await a.evaluate(()=>fetch("/echo",{method:"POST",body:new Uint8Array([255,0,128])}).then(r=>r.arrayBuffer()).then(x=>x.byteLength))
        await b.close()
        await h.dispose()
        await c.routeFromHAR("traffic.har")
        const output=await a.evaluate(async()=>{
            const bytes=await fetch("/bytes").then(r=>r.arrayBuffer())
            return [bytes.byteLength,new Uint8Array(bytes)[255]]
        })
        if(output.join()!=="256,255")throw Error("wrong replay")
        await c.close()
    }""",*opts)
    log=json.loads((folder/"traffic.har").read_text(encoding="utf-8"))["log"]
    assert "resources" not in log
    entries={r["request"]["url"].split("/")[-1]:r for r in log["entries"]}
    assert set(entries)=={"first","popup","bytes","echo"},entries.keys()
    assert len(log["pages"])==2,log["pages"]
    for key in entries:
        file=entries[key]["response"]["content"]["_file"]
        assert file.startswith("resources/") and (folder/file).is_file(),file
    file=entries["echo"]["request"]["postData"]["_file"]
    assert (folder/file).read_bytes()==bytes([255,0,128]),file
    cli("tab-select",tab)
    cli("run-code",'async page=>{await page.context().tracing.startHar("abandoned.har");throw Error("abort")}',*opts,fail=True)
    cli("run-code",'async page=>{const t=page.context().tracing;await t.startHar("second.har");await t.stopHar()}',*opts)
    assert not (folder/"abandoned.har").exists() and (folder/"second.har").is_file()
    cli("har-start")
    cli("eval","fetch('/bytes').then(r=>r.arrayBuffer()).then(b=>b.byteLength)")
    cli("har-stop","har-sidecars/from-cli.har","--content=attach","--resources-dir=har-sidecars/resources")
    cli("har-save","har-sidecars/saved.har.zip","--mode=minimal","--url-filter=**/bytes")
    with zipfile.ZipFile(folder/"saved.har.zip") as z:
        entries=json.loads(z.read("har.har"))["log"]["entries"]
        assert entries and "time" not in entries[0]
        assert z.read(entries[-1]["response"]["content"]["_file"])==bytes(range(256))
    print("Popup HAR, binary request, external deduplication, cancelled scripts and archive reuse passed.")


def check_har_fields(cli, tab, root, engine):
    """Check timing and HTTP fields on the same recording in each browser."""
    log=json.loads((root/"recordings"/"auto.har").read_text())["log"]
    assert log["browser"]["name"]==engine and log["browser"]["version"],log["browser"]
    assert all(p["pageTimings"]["onLoad"]>0 for p in log["pages"][:2]),log["pages"]
    r=cli("run-code",r"""async page=>{
        const c=await browser.newContext()
        const h=await c.tracing.startHar("meta.har")
        const a=await c.newPage("/first")
        await a.evaluate(async()=>{
            await fetch("/api-login").then(r=>r.text())
            await fetch("/headers").then(r=>r.text())
            await fetch("/echo",{method:"POST",headers:{"Content-Type":"application/x-www-form-urlencoded"},body:"a=1&a=b%3Dc"}).then(r=>r.text())
        })
        await h.dispose()
        await c.close()
    }""","--browser-root=.")
    log=json.loads((root/"meta.har").read_text())["log"]
    rows={r["request"]["url"].split("/")[-1]:r for r in log["entries"]}
    assert rows["echo"]["request"]["postData"]["params"]==[{"name":"a","value":"1"},{"name":"a","value":"b=c"}]
    assert sorted(c["name"] for c in rows["api-login"]["response"]["cookies"])==["other","secret"],rows["api-login"]
    assert sorted(c["name"] for c in rows["headers"]["request"]["cookies"])==["other","secret"],rows["headers"]
    assert rows["echo"]["response"]["content"]["size"]==11,rows["echo"]["response"]["content"]
    cli("tab-select",tab)
    print("HAR page timings, request and response cookies and duplicate form fields passed.")


def check_har_update(cli, tab, root):
    """Capture only requests reaching each route and replay their effective arguments."""
    folder=root/"updates"
    folder.mkdir()
    args=["--browser-root=updates"]
    r=cli("run-code",r"""async p=>{
        const c=await browser.newContext()
        await c.routeFromHAR("ctx.har",{update:true,updateContent:"embed",url:/\/(echo|mocked|skipped|redirect|headers)$/})
        const a=await c.newPage("/first")
        const b=await c.newPage("/other")
        await a.route("**/mocked",r=>r.fulfill({body:"mocked",contentType:"text/plain"}))
        await a.routeFromHAR("page.har",{update:true,url:/\/(mocked|skipped|echo|redirect|headers)$/})
        await a.route("**/skipped",r=>r.fulfill({body:"skipped!"}))
        await a.route("**/before/*",r=>r.fallback({url:new URL("/headers",a.url()).href,headers:{"X-Extra":r.request().url().split("/").pop()}}))
        const result=await a.evaluate(async()=>{
            const get=url=>fetch(url).then(r=>r.json()).then(h=>Object.entries(h).find(([k])=>k.toLowerCase()==="x-extra")?.[1])
            const ac=await Promise.all([get("/before/first"),get("/before/second")])
            return [await fetch("/mocked").then(r=>r.text()),
                await fetch("/skipped",{method:"POST",body:"no attachment"}).then(r=>r.text()),
                await fetch("/echo",{method:"POST",body:"recorded!"}).then(r=>r.text()),
                await fetch("/redirect").then(r=>r.json()).then(h=>!!h.Host),...ac]
        })
        await b.evaluate(()=>fetch("/echo",{method:"POST",body:"sibling"}).then(r=>r.text()))
        await a.unrouteAll()
        await a.evaluate(()=>fetch("/echo",{method:"POST",body:"late"}).then(r=>r.text()))
        await c.close()
        return result
    }""",*args)["result"]
    assert r==["mocked","skipped!","recorded!",True,"first","second"],r
    def rows(f):
        return json.loads((folder/f).read_text(encoding="utf-8"))["log"]["entries"]
    def paths(f):
        return [v["request"]["url"].split("/")[-1] for v in rows(f)]
    assert paths("ctx.har")==["headers","headers","echo","redirect","headers","echo","echo"]
    assert paths("page.har")==["headers","headers","mocked","echo","redirect","headers"]
    attachments={data["_file"] for row in rows("page.har")
                 for data in [row["request"].get("postData",{}),row["response"]["content"]] if "_file" in data}
    assert set(p.name for p in folder.iterdir())==attachments|{"page.har","ctx.har"}
    assert all((folder/file).read_bytes()!=b"no attachment" for file in attachments)
    rr=cli("run-code",r"""async p=>{
        const c=await browser.newContext()
        const a=await c.newPage("/first")
        await a.routeFromHAR("page.har")
        await a.route("**/before/*",r=>r.fallback({url:new URL("/headers",a.url()).href,headers:{"X-Extra":r.request().url().split("/").pop()}}))
        const result=await a.evaluate(async()=>{
            const get=url=>fetch(url).then(r=>r.json()).then(h=>Object.entries(h).find(([k])=>k.toLowerCase()==="x-extra")?.[1])
            return [await fetch("/mocked").then(r=>r.text()),
                await fetch("/echo",{method:"POST",body:"recorded!"}).then(r=>r.text()),
                await fetch("/redirect").then(r=>r.json()).then(h=>!!h.Host),await get("/before/first"),await get("/before/second")]
        })
        await c.close()
        return result
    }""",*args)["result"]
    assert rr==["mocked","recorded!",True,"first","second"],rr
    cli("tab-select",tab)
    path=folder/"ctx.har"
    old=path.read_bytes()
    cli("run-code",'async p=>{await p.routeFromHAR("ctx.har",{update:true});throw Error("cancel")}',*args,fail=True)
    assert old==path.read_bytes()
    cli("run-code",'async p=>{await p.context().tracing.startHar("ctx.har")}',*args,fail=True)
    assert old==path.read_bytes()
    (folder/"notes.txt").write_text("keep this file")
    cli("run-code",'async p=>p.routeFromHAR("notes.txt",{update:true})',*args,fail=True)
    assert (folder/"notes.txt").read_text()=="keep this file"
    for name in ["ctx.har","new.har.zip","new.har.zip"]:
        cli("run-code",r"""async p=>{
            const c=await browser.newContext()
            await c.routeFromHAR(args,{update:true,updateContent:"embed",updateMode:"full",url:"**/bytes"})
            const a=await c.newPage("/first")
            await a.evaluate(()=>fetch("/bytes").then(r=>r.arrayBuffer()).then(b=>b.byteLength))
            await c.close()
        }""","--arg="+json.dumps(name),*args)
        if name.endswith("zip"):
            with zipfile.ZipFile(folder/name) as z:
                archive=json.loads(z.read("har.har"))
        else:
            archive=json.loads(path.read_bytes())
        assert len(archive["log"]["pages"])==1
        assert len(archive["log"]["entries"])==1
        assert base64.b64decode(archive["log"]["entries"][0]["response"]["content"]["text"])==bytes(range(256))
    cli("tab-select",tab)
    r=cli("run-code",r"""async p=>{
        const first=await browser.newContext()
        const second=await browser.newContext()
        for(const ctx of [first,second])await ctx.routeFromHAR("ctx.har",{update:true,updateContent:"embed"})
        await first.newPage("/first")
        await second.newPage("/other")
        await second.close()
        try{await first.close()}catch(e){return e.message}
    }""",*args)["result"]
    assert "destination changed" in r and paths("ctx.har")==["other"],r
    cli("tab-select",tab)
    print("HAR recording, replay, cancellation, replacement and conflicting updates passed.")
    cli("run-code",r"""async p=>{
        const c=await browser.newContext()
        const a=await c.newPage("/first")
        const filter=u=>u.pathname==="/bytes"
        await a.routeFromHAR("selected.har",{update:true,url:filter})
        await a.evaluate(async()=>{await fetch("/headers").then(r=>r.text());await fetch("/bytes").then(r=>r.arrayBuffer())})
        await c.close()
        const b=await browser.newContext()
        const q=await b.newPage("/first")
        await q.route("**/headers",route=>route.fulfill({body:"pass"}))
        await q.routeFromHAR("selected.har",{url:filter})
        const results=await q.evaluate(async()=>[await fetch("/headers").then(r=>r.text()),await fetch("/bytes").then(r=>r.arrayBuffer()).then(b=>b.byteLength)])
        await b.close()
        expect(results).toEqual(["pass",256])
    }""",*args)
    assert [r["request"]["url"].split("/")[-1] for r in rows("selected.har")]==["bytes"]
    cli("tab-select",tab)
    print("URL predicates passed.")


def check_popup_commit(cli, origin):
    """Both event streams must return the same page with the committed URL."""
    r=cli("run-code",r"""async p=>{
        const result=[]
        for(const url of ["/popup","about:blank","","/popup?round=2"]){
            const a=p.waitForEvent("popup",{timeout:5000})
            const b=p.context().waitForEvent("page",{timeout:5000})
            await p.evaluate(url=>{window.open(url)},url)
            const child=await a, other=await b
            const row=[url,child.url(),other.url(),child===other,await child.opener()===p]
            try{
                await child.waitForLoadState("load",{timeout:2500})
                row.push(await child.evaluate(()=>[location.href,document.title]))
            }catch(e){row.push(e.message)}
            await child.close()
            result.push(row)
        }
        return result
    }""")["result"]
    for url,page_url,context_url,same,opener,document in r:
        expected=origin+url if url.startswith("/") else "about:blank"
        assert page_url==context_url==expected and same and opener,r
        assert document==[expected, "Local only" if url.startswith("/") else ""],r
    print("Popup identity, first committed URL and intentional blank documents passed.")


def check_page_lifecycle(cli, tab):
    """Keep document, page, context and browser events distinct."""
    r=cli("run-code",r"""async p=>{
        const rows=[]
        const pending=browser.waitForEvent("context",{timeout:3000})
        const ctx=await browser.newContext()
        ctx.setDefaultTimeout(3000)
        rows.push(["context",await pending===ctx])
        const page=await ctx.newPage()
        const watch=(source,name,item)=>source.on(name,s=>rows.push([name,s===item]))
        watch(ctx,"close",ctx)
        watch(ctx,"pageclose",page)
        watch(ctx,"pageload",page)
        watch(page,"domcontentloaded",page)
        watch(page,"load",page)
        watch(page,"close",page)
        page.once("error",e=>rows.push(["error",e.message]))
        page.once("console",async m=>{throw Error("handled")})
        const loaded=ctx.waitForEvent("pageload")
        await page.goto("/first")
        rows.push(["loaded",await loaded===page])
        await page.evaluate(()=>console.log("readback"))
        const messages=await page.consoleMessages()
        rows.push(["console",messages.some(m=>m.text()==="readback"&&m.page()===page)])
        const we=ctx.waitForEvent("weberror")
        await page.evaluate(()=>setTimeout(()=>{throw Error("fail")},0))
        const err=await we
        rows.push(["web",err.page()===page,err.error().message,err.location()])
        await page.goto("/second")
        const present=messages=>messages.some(m=>m.text()==="readback")
        const thrown=errors=>errors.some(e=>e.message==="fail")
        rows.push(["history",present(await page.consoleMessages()),present(await page.consoleMessages({filter:"all"})),thrown(await page.pageErrors({filter:"all"}))])
        await page.clearConsoleMessages()
        rows.push(["clear",present(await page.consoleMessages({filter:"all"})),thrown(await page.pageErrors({filter:"all"}))])
        await page.clearPageErrors()
        rows.push(["errors",thrown(await page.pageErrors({filter:"all"}))])
        const ended=ctx.waitForEvent("pageclose")
        const closed=ctx.waitForEvent("close")
        await page.close()
        rows.push(["ended",await ended===page,page.isClosed(),ctx.isClosed(),ctx.pages().length])
        await ctx.close()
        rows.push(["done",await closed===ctx,ctx.isClosed(),page.context()===ctx])
        // The popup receives no direct command between subscription and
        // dismissal. Both journals must still refer to its original page.
        const group=await browser.newContext()
        group.setDefaultTimeout(3000)
        const opener=await group.newPage()
        const popup=opener.waitForEvent("popup")
        await opener.evaluate(()=>{window.child=window.open("about:blank")})
        const child=await popup
        child.on("console",m=>rows.push(["message",m.text(),m.page()===child]))
        child.on("close",p=>rows.push(["child",p===child,p.isClosed()]))
        group.on("pageclose",p=>rows.push(["removed",p===child]))
        await opener.evaluate(()=>window.child.console.log("shared"))
        await opener.evaluate(()=>window.child.close())
        const deadline=Date.now()+2500
        while(!child.isClosed() && Date.now()<deadline)await opener.waitForTimeout(25)
        const dismissed=group.waitForEvent("pageclose")
        await group.close()
        rows.push(["dismissed",await dismissed===opener])
        return rows
    }""")["result"]
    loads=[["domcontentloaded",True],["load",True],["pageload",True]]
    assert r[:7]==[["context",True],*loads,["loaded",True],["error","handled"],["console",True]],r
    assert r[7][:3]==["web",True,"fail"] and set(r[7][3])=={"url","line","column"},r
    assert r[8:]==[*loads,["history",False,True,True],["clear",False,True],["errors",False],
        ["close",True],["pageclose",True],["ended",True,True,False,0],["close",True],["done",True,True,True],
        ["message","shared",True],["child",True,True],["removed",True],["removed",False],["dismissed",True]],r
    # Closing the selected page intentionally leaves no selection. An
    # unrelated context must never become an implicit input target.
    cli("tab-select",tab)
    print("Page lifecycle, context event identities, console history and independent error handling passed.")


class LocalProxy(BaseHTTPRequestHandler):
    """Terminate the tunnel locally. No test proxy forwards any request."""
    protocol_version = "HTTP/1.1"

    def handle(self):
        # Shutting down a browser can reset an idle keep-alive socket.
        try:
            super().handle()
        except ConnectionResetError:
            pass

    def log_message(self, *args):
        pass

    def authorize(self):
        auth = self.headers.get("Proxy-Authorization")
        self.server.seen.append((self.command, self.path, auth))
        if auth == self.server.auth:
            return True
        self.send_response(407)
        self.send_header("Proxy-Authenticate", 'Basic realm="Fixture"')
        self.send_header("Content-Length", "0")
        self.end_headers()
        return False

    def do_CONNECT(self):
        if self.authorize():
            self.send_response(200, "Established")
            self.end_headers()
            self.tunnel = self.path

    def do_GET(self):
        if getattr(self, "tunnel", None):
            self.server.origins.append((self.path, self.headers.get("Proxy-Authorization")))
        elif not self.authorize():
            return
        if self.path.endswith("/direct"):
            self.send_response(302)
            self.send_header("Location", self.server.origin + "/headers")
            body = b""
        else:
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            body = self.server.reply
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def start_proxy(server, origin, reply=b"proxied"):
    server.auth = "Basic " + base64.b64encode(b"example:private-test").decode()
    server.origin, server.reply = origin, reply
    server.seen, server.origins = [], []
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return {"server": f"127.0.0.1:{server.server_port}", "username": "example",
            "password": "private-test", "bypass": " .local.invalid, 127.0.0.1 "}


def check_browser_proxy(cli, root, origin):
    """Two proxy endpoints serve different content at the same address."""
    with ThreadingHTTPServer(("127.0.0.1", 0), LocalProxy) as first, \
            ThreadingHTTPServer(("127.0.0.1", 0), LocalProxy) as second:
        launch = start_proxy(first, origin, b"launch")
        override = start_proxy(second, origin, b"context")
        override["username"] = "second"
        second.auth = "Basic " + base64.b64encode(b"second:private-test").decode()
        cfg = json.loads((root / "browser.json").read_text(encoding="utf-8"))
        cfg["browser"]["launchOptions"]["proxy"] = launch
        (root / "proxy.json").write_text(json.dumps(cfg), encoding="utf-8")
        def selected(*args, **kwargs):
            return cli("-s", "proxy", *args, **kwargs)
        try:
            opened = selected("open", "--config=proxy.json")
            try:
                assert "private-test" not in json.dumps(opened)
                assert "private-test" not in json.dumps(selected("get-config"))
                rows = selected("run-code", """async p=>{
                    const rows=[]
                    async function visit(ctx, page) {
                        const dest="http://site.invalid/page"
                        const api=await ctx.request.get(dest,{timeout:5000})
                        if(!page)page=await ctx.newPage()
                        const res=await page.goto(dest,{timeout:15000})
                        rows.push([await api.text(),res.status(),await page.evaluate(()=>document.body.innerText.trim())])
                        const direct=await page.goto(args.origin+"/first",{timeout:15000})
                        rows.push([direct.status(),await page.title(),await (await page.request.get(args.origin+"/api-keepalive")).text()])
                        return page
                    }
                    await visit(p.context(),p)
                    const left=await browser.newContext({name:"left",proxy:args.proxy,
                        httpCredentials:{username:"other",password:"server",origin:args.origin}})
                    const right=await browser.newContext({name:"right"})
                    const a=await visit(left)
                    const b=await visit(right)
                    await visit(left,a)
                    await left.close()
                    await visit(right,b)
                    await right.close()
                    return rows
                }""", "--arg=" + json.dumps({"proxy": override, "origin": origin}))["result"]
                direct = [200, "Local only", "ok"]
                assert rows == [["launch", 200, "launch"], direct, ["context", 200, "context"],
                                direct, ["launch", 200, "launch"], direct, ["context", 200, "context"],
                                direct, ["launch", 200, "launch"], direct], rows
                for server in (first, second):
                    assert ("CONNECT", "site.invalid:80", server.auth) in server.seen, server.seen
                    assert ("GET", "http://site.invalid/page", server.auth) in server.seen, server.seen
                    assert all(auth is None or auth == server.auth for _, _, auth in server.seen), server.seen
                    assert all(credential is None for path, credential in server.origins)
                    assert not any(origin.split("//")[1] in path for _, path, _ in server.seen), server.seen
            finally:
                selected("close")
        finally:
            first.shutdown()
            second.shutdown()
    print("Browser launch and context proxy credentials, routing and API isolation passed.")


def check_api_proxy(cli, root, origin):
    with ThreadingHTTPServer(("127.0.0.1", 0), LocalProxy) as server:
        proxy = start_proxy(server, origin)
        try:
            result = cli("""
                const api=await request.newContext({proxy:args.proxy,timeout:5000})
                const recording=await api.tracing.startHar("proxy.har")
                const remote="http://api.invalid"
                const a=await api.get(remote+"/first")
                const b=await api.get(remote+"/direct")
                const c=await api.get(args.origin+"/cross")
                const d=await api.get(remote+"/last")
                await recording.dispose()
                const answer=[a.url(),await b.json(),c.url(),await c.text(),d.timing().connectStart]
                await api.dispose()
                const denied=await request.newContext({proxy:{server:args.proxy.server},timeout:5000})
                let failed=false
                try{await denied.get(args.origin+"/headers")}catch{failed=true}
                await denied.dispose()
                return [...answer,failed]
            """, "--args=" + json.dumps({"proxy": proxy, "origin": origin}), "--browser-root=.", entry="run")["result"]
            assert result[0] == "http://api.invalid/first", result
            headers = {k.lower(): v for k, v in result[1].items()}
            assert headers["host"] == origin.split("//")[1] and "proxy-authorization" not in headers, result
            assert result[2:] == [origin.replace("127.0.0.1", "localhost") + "/headers", "proxied", -1, True], result
            host = origin.split("//")[1]
            assert server.seen == [("CONNECT", "api.invalid:80", server.auth),
                                   ("CONNECT", host.replace("127.0.0.1", "localhost"), server.auth),
                                   ("CONNECT", host, None)], server.seen
            assert server.origins == [(p, None) for p in ["/first", "/direct", "/headers", "/last"]], server.origins
            har = (root / "proxy.har").read_bytes().lower()
            assert b"proxy-authorization" not in har and b"private-test" not in har and server.auth.lower().encode() not in har
        finally:
            server.shutdown()
    print("Authenticated CONNECT, redirect routing, pooled reuse and credential isolation passed.")


def check_request_timing(cli, origin):
    """Check live DNS and connection timings, then reuse the same HTTP socket."""
    data=cli("""
        const api=await request.newContext({baseURL:args.origin.replace("127.0.0.1","localhost")})
        const rows=[]
        for(const url of ["/api-keepalive","/api-keepalive","/redirect"]){
            const response=await api.get(url)
            const t=response.timing()
            t.startTime=0
            rows.push([response.url(),await response.serverAddr(),await response.securityDetails(),response.timing()])
        }
        await api.dispose()
        return rows
    ""","--args="+json.dumps({"origin":origin}),entry="run")["result"]
    for url,addr,security,t in data:
        assert addr=={"ipAddress":"127.0.0.1","port":int(origin.split(":")[-1])},data
        assert security is None and t["secureConnectionStart"]==-1,data
        assert abs(t["startTime"]-time.time()*1000)<45000,data
        assert 0<=t["requestStart"]<=t["responseStart"]<=t["responseEnd"]<45000,data
    first,again=data[0][3],data[1][3]
    assert first["domainLookupStart"]==0<=first["domainLookupEnd"]==first["connectStart"],data
    assert first["connectStart"]<=first["connectEnd"]==first["requestStart"],data
    assert again["domainLookupStart"]==again["domainLookupEnd"]==again["connectStart"]==again["connectEnd"]==-1,data
    assert data[2][0].endswith("/headers"),data
    # The typed body spans multiple reads and is much larger than
    # the interpreter's limit for ordinary arrays of JS values.
    sample=cli("""
        const api=await request.newContext({baseURL:args.origin})
        const response=await api.get("/large-bytes")
        const bytes=await response.body()
        await response.dispose()
        await api.dispose()
        return [bytes instanceof Uint8Array,bytes.length,bytes[262143],bytes[262144],bytes.at(-1)]
    ""","--args="+json.dumps({"origin":origin}),entry="run")["result"]
    assert sample==[True,4097*256,255,0,255],sample
    print("API peer address, DNS, connection reuse and final redirect timing passed.")


def check_dialog_events(cli):
    """Answer a synchronous prompt without replaying its outer command."""
    r=cli("run-code",r"""async p=>{
        p.setDefaultTimeout(3500)
        const ctx=p.context(),rows=[]
        const opened=[],closed=[]
        const log=d=>{opened.push(d);rows.push([d.type(),d.message(),d.defaultValue(),d.page()===p])}
        ctx.on("dialogclosed",d=>closed.push([d.message(),opened.includes(d)]))
        p.once("dialog",async d=>{log(d);await d.accept("yes")})
        rows.push(await p.evaluate(()=>prompt("ask","start")))
        ctx.once("dialog",d=>{log(d);return d.dismiss()})
        rows.push(await p.evaluate(()=>confirm("confirm?")))
        const c=p.waitForEvent("dialogclosed")
        rows.push(await p.evaluate(()=>confirm("auto?")))
        rows.push((await c).message())
        p.on("dialog",d=>{log(d);void d.accept()})
        rows.push(await p.evaluate(()=>{alert("one");alert("two");return 23}))
        await p.removeAllListeners("dialog")
        const next=p.waitForEvent("dialog")
        const answer=p.evaluate(()=>prompt("manual",""))
        const d=await next
        log(d)
        await d.accept("ok")
        rows.push(await answer)
        let stale=false
        try{await d.dismiss()}catch{stale=true}
        return [rows,closed,stale]
    }""")["result"]
    assert r[0]==[["prompt","ask","start",True],"yes",["confirm","confirm?","",True],False,False,
        "auto?",["alert","one","",True],["alert","two","",True],23,["prompt","manual","",True],"ok"],r
    assert r[1]==[["ask",True],["confirm?",True],["auto?",False],["one",True],["two",True],["manual",True]],r
    assert r[2] is True,r
    print("Blocking dialogs, close identity, automatic dismissal and explicit waiters passed.")
    check_before_unload(cli)


def check_before_unload(cli):
    """A cancelled close preserves the document and all existing handles."""
    r=cli("run-code",r"""async page=>{
        const ctx=page.context(),events=[]
        async function make(){
            const p=await ctx.newPage()
            p.setDefaultTimeout(12000)
            await p.goto("/first")
            await p.setContent('<button>Save</button>')
            await p.evaluate(()=>{
                window.onbeforeunload=e=>{e.preventDefault();e.returnValue="Confirm";return "Confirm"}
            })
            await p.locator("button").click()
            return p
        }
        const p=await make(),h=await p.locator("button").elementHandle()
        p.on("close",c=>events.push(["close",c===p]))
        ctx.once("pageclose",c=>events.push(["pageclose",c===p]))
        p.once("dialog",async d=>{events.push(d.type(),d.page()===p);await d.dismiss()})
        await p.close({runBeforeUnload:true})
        events.push(p.isClosed(),await h.textContent())
        await p.locator("button").click()
        const [dialog]=await Promise.all([p.waitForEvent("dialog"),p.close({runBeforeUnload:true})])
        events.push(dialog.type(),p.isClosed())
        await dialog.dismiss()
        events.push(await p.title())
        await p.locator("button").click()
        const [last]=await Promise.all([p.waitForEvent("dialog"),p.close({runBeforeUnload:true})])
        await last.accept()
        // Subscribe after the reply to exercise fast native detachment.
        events.push(await p.waitForEvent("close")===p,p.isClosed(),!ctx.pages().includes(p))
        await p.close()
        const a=await make()
        a.once("dialog",d=>d.accept())
        a.on("close",()=>events.push("listener"))
        await a.close({runBeforeUnload:true})
        events.push(a.isClosed())
        const q=await make()
        const done=q.waitForEvent("close")
        await q.close({runBeforeUnload:true})
        events.push(await done===q,q.isClosed())
        const blank=await ctx.newPage()
        blank.setDefaultTimeout(10000)
        await blank.close({runBeforeUnload:true})
        events.push(blank.isClosed())
        await page.bringToFront()
        return events
    }""")["result"]
    assert r==["beforeunload",True,False,"Save","beforeunload",False,"",
               ["close",True],["pageclose",True],True,True,True,"listener",True,True,True,True],r
    print("Unload dismissal, deferred acceptance, close identity and blank-page close passed.")
    # A live page in another context must never inherit the selected
    # tab's keyboard or mouse after a native, direct or context close.
    selection=cli("run-code",r"""async page=>{
        const browser=page.context().browser()
        const other=await browser.newContext()
        try{
            const answer=[]
            for(const mode of ["direct","unload","context"]){
                const p=await other.newPage()
                if(mode==="context")await other.close()
                else await p.close({runBeforeUnload:mode==="unload"})
                const info=await browser.info()
                let safe=false
                try{await browser.action("title")}catch{safe=true}
                answer.push([mode,!info.selected,safe,info.tabs.length>0])
                await page.bringToFront()
            }
            return answer
        }finally{await other.close()}
    }""")["result"]
    assert selection==[[mode,True,True,True] for mode in ("direct","unload","context")],selection


def check_dialog_isolation(cli, tab):
    """A stale prompt cannot answer either of two simultaneous tab prompts."""
    r=cli("run-code",r"""async p=>{
        p.setDefaultTimeout(8000)
        await p.evaluate(()=>{document.querySelector("button").onclick=()=>window.ok=confirm("no listener")})
        await p.getByRole("button").click()
        let current=await p._run("dialog")
        if(current)await p._run("dialog-dismiss")
        const done=await p.evaluate(()=>window.ok)
        const ctx=p.context(),events=[]
        const q=await ctx.newPage("/other")
        let old
        p.once("dialog",async d=>{old=d;await d.accept()})
        await p.evaluate(()=>alert("first"))
        p.once("dialog",async d=>{
            try{await old.accept()}catch(e){events.push("expired")}
            await d.dismiss()
        })
        await p.evaluate(()=>alert("second"))
        const a=p.waitForEvent("dialog",{timeout:3000}),b=q.waitForEvent("dialog",{timeout:3000})
        const x=p.evaluate(()=>prompt("left")),y=q.evaluate(()=>prompt("right"))
        const [left,right]=await Promise.all([a,b])
        await right.accept("right")
        await left.accept("left")
        const values=await Promise.all([x,y])
        await q.close()
        return [current,done,events,values]
    }""")["result"]
    assert r==[None,False,["expired"],["left","right"]],r
    cli("tab-select",tab)
    print("Simultaneous dialogs stayed bound to their own tabs.")


def check_http_headers(cli, root, origin):
    info=cli(r"""
        const api=await request.newContext({baseURL:args})
        const recording=await api.tracing.startHar("fields.har")
        const results=[]
        for(let i=0;i<2;i++){
            const response=await api.get("/wire-headers",{headers:{"X-sEnT":"custom"}})
            results.push([response.statusText(),response.headersArray(),response.headers(),await response.json(),response.timing()])
        }
        await recording.dispose()
        await api.dispose()
        return results
    ""","--args="+json.dumps(origin),"--browser-root=.",entry="run")["result"]
    archive=json.loads((root/"fields.har").read_bytes())["log"]["entries"]
    assert len(archive)==2
    expected=[{"name":"X-FiElD","value":"first:one"},{"name":"x-OTHER","value":"separate"},{"name":"x-fIeld","value":"last"}]
    for (reason,raw,combined,sent,timing),entry in zip(info,archive):
        assert reason==entry["response"]["statusText"]=="Fixture accepted",reason
        assert [h for h in raw if h["name"].lower().startswith("x-")]==expected,raw
        assert raw==entry["response"]["headers"],entry
        assert ["X-sEnT","custom"] in sent,sent
        assert {"name":"X-sEnT","value":"custom"} in entry["request"]["headers"],entry
        assert combined["x-field"]=="first:one, last" and "x-early" not in combined,combined
    assert info[1][4]["connectStart"]==-1
    print("API status phrase, ordered mixed-case response headers and HAR on a reused socket passed.")


def check_trace_files(cli,root,origin):
    """Read an active trace as a concurrent viewer and compare it with the export."""
    folder=root/"trace-output"
    folder.mkdir()
    def cmd(*args,**kwargs):
        return cli("-s","live",*args,**kwargs)
    def rows(path,accept):
        end=time.monotonic()+5
        items=[]
        while time.monotonic()<end:
            if path.exists():
                # The writer may still be in the middle of the last row.
                items=[json.loads(line) for line in path.read_bytes().split(b"\n")[:-1]]
                if accept(items):
                    return items
            time.sleep(.025)
        raise AssertionError((path,list(r.get("type") for r in items[-5:])))
    cmd("open","/first","--config=browser.json","--artifacts-dir=trace-other","--traces-dir=trace-output")
    try:
        for name in ("../outside",r"a\b","..","bad:name","NUL","com1.other"," name"):
            cmd("tracing-start","--name="+name,"--live",fail=True)
        assert not (root/"outside.trace").exists()
        (folder/"busy.network").write_bytes(b"unrelated")
        cmd("tracing-start","--name=busy","--live",fail=True)
        assert (folder/"busy.network").read_bytes()==b"unrelated" and not (folder/"busy.trace").exists()
        info=cmd("tracing-start","--name=watch","--live","--title=During","--aria-snapshots","--screen-snapshots")["result"]
        assert info=={"name":"watch","trace":"watch.trace","network":"watch.network","live":True},info
        path=folder/info["trace"]
        network=folder/info["network"]
        assert json.loads(path.read_bytes())["title"]=="During"
        cmd("fill","input","sample")
        cmd("eval",'(async()=>{console.log("captured");await fetch("/bytes").then(r=>r.arrayBuffer())})()')
        events=rows(path,lambda items:any(r["type"]=="console" and "captured" in r["text"] for r in items))
        assert {"screencast-frame","screenshot","aria-snapshot","before","after"}<={r["type"] for r in events},[r["type"] for r in events]
        for event in events:
            if "file" in event:
                assert (folder/event["file"]).stat().st_size
        entries=rows(network,lambda items:any(r["snapshot"]["request"]["url"]==origin+"/bytes" for r in items))
        body=next(r["snapshot"]["response"]["content"] for r in entries if r["snapshot"]["request"]["url"]==origin+"/bytes")
        assert (folder/body["_file"]).read_bytes()==bytes(range(256))
        cmd("tracing-start-chunk","--name=busy",fail=True)
        cmd("title")
        cmd("tracing-stop-chunk","first-watch.zip")
        assert not (root/"trace-other"/"watch.trace").exists()
        with zipfile.ZipFile(root/"first-watch.zip") as z:
            assert z.read("trace.trace")==path.read_bytes() and z.read("trace.network")==network.read_bytes()
            assert b'"title":"title"' in z.read("trace.trace")
        chunk=cmd("tracing-start-chunk","Next")["result"]
        assert chunk["trace"]=="watch-chunk1.trace" and chunk["network"]=="watch.network"
        cmd("title")
        cmd("tracing-stop-chunk","--discard")
        assert (folder/"watch-chunk1.trace").exists()
        cmd("tracing-start-chunk","--name=renamed")
        cmd("tracing-stop","--discard")
        assert (folder/"renamed.network").read_bytes()==network.read_bytes()
        assert (folder/"renamed.trace").is_file()
        cmd("tracing-start","--name=watch",fail=True)
        files=set(folder.rglob("*"))
        cmd("tracing-start","--name=discarded","--aria-snapshots","--screen-snapshots")
        cmd("title")
        rows(folder/"discarded.trace",lambda items:any(r["type"]=="after" for r in items))
        cmd("tracing-stop","--discard")
        assert set(folder.rglob("*"))-files=={folder/"discarded.network"},set(folder.rglob("*"))-files
        receipt=cmd("run-code",r"""async page=>{
            const ctx=page.context()
            const t=ctx.request.tracing
            const first=await t.start({snapshots:true,name:"client",live:true,sources:true})
            await ctx.request.get("/bytes")
            await t.stopChunk()
            const next=await t.startChunk()
            await ctx.request.get("/headers")
            await t.stop()
            return [first.files,next.files]
        }""")["result"]
        assert receipt[0]["trace"]=="client.trace" and receipt[1]["trace"]=="client-chunk1.trace",receipt
        assert (folder/"client.trace").is_file() and (folder/"client-chunk1.trace").is_file()
        assert b"/headers" in (folder/"client.network").read_bytes() and b"/bytes" not in (folder/"client.network").read_bytes()
        assert any((folder/"src").iterdir())
        # Script cleanup, explicit close and failed writer startup cannot
        # leave this context owned by a previous invocation.
        cmd("run-code",r"""async p=>{
            await p.context().tracing.start({name:"abort"})
            await p.title()
            throw Error("interrupted")
        }""",fail=True)
        deadline=time.monotonic()+5
        while (folder/"abort.trace").exists() and time.monotonic()<deadline:
            time.sleep(.025)
        assert not (folder/"abort.trace").exists()
        cmd("run-code",r"""async p=>{
            await p.context().tracing.start({name:"interrupted",live:true})
            await p.title()
            throw Error("interrupted")
        }""",fail=True)
        rows(folder/"interrupted.trace",lambda items:any(r["type"]=="after" for r in items))
        cmd("tracing-start","--name=closing","--live")
        cmd("title")
    finally:
        cmd("close")
    assert b'"type":"after"' in (folder/"closing.trace").read_bytes()
    print("Live traces, continuous network, API chunks, name collisions, export and discard passed.")


def check_trace_network(cli, root, tab):
    """A chunk only carries earlier network data from its own browser context."""
    (root/"trace-data").mkdir()
    cli("run-code",r"""async page=>{
        const ctx=await browser.newContext()
        const trace=ctx.tracing
        await trace.start({snapshots:true,screenshots:true})
        const har=await trace.startHar("shared-read.har")
        const child=await ctx.newPage("/first")
        await child.evaluate(async()=>{
            await fetch("/bytes").then(r=>r.arrayBuffer())
            await fetch("/echo",{method:"POST",body:"posted"}).then(r=>r.text())
        })
        await child.close()
        await trace.stopChunk({path:"original.zip"})
        await page.evaluate(async()=>{await fetch("/excluded")})
        const later=await ctx.newPage("/headers")
        await trace.startChunk({title:"Revisit"})
        await later.title()
        await har.dispose()
        await trace.stop({path:"continued.zip"})
        await ctx.close()
    }""","--browser-root=trace-data")
    folder=root/"trace-data"
    for path in ["original.zip","continued.zip"]:
        with zipfile.ZipFile(folder/path) as z:
            entries=[json.loads(line)["snapshot"] for line in z.read("trace.network").splitlines()]
            rows={r["request"]["url"].split("/")[-1]:r for r in entries}
            assert "excluded" not in rows and ("headers" in rows)==(path=="continued.zip"),list(rows)
            assert z.read(rows["bytes"]["response"]["content"]["_file"])==bytes(range(256))
            assert z.read(rows["echo"]["request"]["postData"]["_file"])==b"posted"
            assert z.read(rows["echo"]["response"]["content"]["_file"])==b"posted"
            assert (b"Revisit" in z.read("trace.trace"))==(path=="continued.zip")
    entries=json.loads((folder/"shared-read.har").read_bytes())["log"]["entries"]
    content=next(r["response"]["content"] for r in entries if r["request"]["url"].endswith("/bytes"))
    assert base64.b64decode(content["text"])==bytes(range(256))
    cli("tab-select",tab)
    print("Browser trace bodies survive page close, HAR sharing and chunk boundaries.")


def check_api_tracing(cli, origin, tab, root):
    """Ensure client, page and browser recordings see only their own exchanges."""
    folder=root/"api-traces"
    folder.mkdir()
    opts=["--arg="+json.dumps(origin),"--browser-root=api-traces"]
    visits=len(Page.visits)
    posts=len(Page.posts)
    r=cli("run-code",r"""async p=>{
        const api=await request.newContext({baseURL:args})
        const ctx=await browser.newContext()
        const q=await ctx.newPage("/first")
        const standalone=api.tracing
        const linked=ctx.request.tracing
        let invalid=0
        try{await standalone.startHar("../outside.har")}catch{invalid++}
        const hold=await standalone.startHar("client.har")
        try{await standalone.startHar("duplicate.har")}catch{invalid++}
        await linked.startHar("shared.har.zip")
        await Promise.all([standalone.start({snapshots:true,sources:true}),linked.start({snapshots:true}),ctx.tracing.start({snapshots:true})])
        await q.goto("/second")
        const group=await standalone.group("Submit")
        const post=await api.post("/echo",{headers:{"Cookie":"a=b=c; empty; c=d"},data:{foo:"bar"}})
        await group.dispose()
        await Promise.all([api.get("/redirect"),q.request.get("/compressed")])
        await standalone.stopChunk({path:"first.zip"})
        await api.get("/api-login")
        const second=await standalone.startChunk({title:"After redirect"})
        try{await api.get("/invalid",{failOnStatusCode:true})}catch{invalid++}
        await standalone.stopChunk({path:"second.zip"})
        await second.dispose()
        await standalone.stop()
        await linked.stop({path:"shared.zip"})
        await ctx.tracing.stop({path:"browser.zip"})
        await hold.dispose()
        const late=await standalone.startHar("minimal.har",{mode:"minimal",urlFilter:/\/bytes$/})
        await hold.dispose()
        await api.get("/headers")
        await api.get("/bytes")
        await late.dispose()
        await linked.stopHar()
        const disposed=await linked.startHar("closing.har",{content:"attach"})
        await q.request.post("/echo",{data:new Uint8Array([255,0,128]),headers:{"Content-Type":"application/octet-stream"}})
        await ctx.close()
        await disposed.dispose()
        await api.dispose()
        return [invalid,post.timing(),ctx.tracing!==linked,q.request===ctx.request]
    }""",*opts)["result"]
    assert r[0]==3 and r[2:]==[True,True],r
    assert Page.posts[posts:].count("/echo")==2 and Page.visits[visits:].count("/redirect")==1
    assert not (root/"outside.har").exists() and not (folder/"duplicate.har").exists()
    def paths(rows):
        return [item["request"]["url"].split("/")[-1] for item in rows]
    def trace(path):
        with zipfile.ZipFile(folder/path) as z:
            assert z.testzip() is None
            events=[json.loads(line) for line in z.read("trace.trace").splitlines()]
            rows=[json.loads(line)["snapshot"] for line in z.read("trace.network").splitlines()]
            files={name:z.read(name) for name in z.namelist() if name.startswith(("resources/","src/"))}
            return events, rows, files
    events,rows,files=trace("first.zip")
    assert paths(rows)==["echo","redirect","headers"],paths(rows)
    refs={r["_apiRequestRef"] for r in rows}
    assert len(refs)==1 and list(refs)[0].startswith("request-context@")
    before=[row for row in events if row["type"]=="before"]
    assert len(before)==3 and before[1]["parentId"]==before[0]["callId"] and "parentId" not in before[2]
    assert before[1]["class"]=="APIRequestContext" and before[1]["method"]=="fetch"
    site=before[1]["stack"][0]
    source="src/"+hashlib.sha1(site["file"].encode()).hexdigest()+Path(site["file"]).suffix
    assert site["line"]>0 and b"standalone.start" in files[source]
    assert files[rows[0]["request"]["postData"]["_file"]]==files[rows[0]["response"]["content"]["_file"]]==b'{"foo":"bar"}'
    events,rows,files=trace("second.zip")
    assert paths(rows)==["invalid"] and any("404" in row.get("error",{}).get("message","") for row in events)
    events,rows,files=trace("shared.zip")
    assert paths(rows)==["compressed"] and rows[0]["_apiRequestRef"] not in refs
    assert files[rows[0]["response"]["content"]["_file"]]==b"decoded"
    events,rows,files=trace("browser.zip")
    assert "second" in paths(rows) and "compressed" not in paths(rows)
    assert all("_apiRequestRef" not in row for row in rows)
    entries=json.loads((folder/"client.har").read_bytes())["log"]["entries"]
    assert paths(entries)==["echo","redirect","headers","api-login","invalid"],paths(entries)
    post,redirect=entries[:2]
    assert post["request"]["cookies"]==[{"name":"a","value":"b=c"},{"name":"","value":"empty"},{"name":"c","value":"d"}],post
    assert post["request"]["bodySize"]==post["response"]["bodySize"]==13
    assert post["response"]["content"]["text"]=='{"foo":"bar"}' and post["_serverPort"]==int(origin.split(":")[-1])
    assert abs(post["time"]-r[1]["responseEnd"])<1e-5
    assert abs(sum(max(0,post["timings"][k]) for k in ("blocked","dns","connect","send","wait","receive"))-post["time"])<1e-5
    assert redirect["response"]["bodySize"]==redirect["response"]["content"]["size"]==-1
    assert redirect["response"]["redirectURL"]=="/headers" and len(entries[3]["response"]["cookies"])==2
    minimal=json.loads((folder/"minimal.har").read_bytes())["log"]["entries"]
    assert paths(minimal)==["bytes"] and minimal[0]["request"]["cookies"]==[] and minimal[0]["response"]["bodySize"]==-1
    with zipfile.ZipFile(folder/"shared.har.zip") as z:
        rows=json.loads(z.read("har.har"))["log"]["entries"]
        assert paths(rows)==["compressed"] and z.read(rows[0]["response"]["content"]["_file"])==b"decoded"
    rows=json.loads((folder/"closing.har").read_bytes())["log"]["entries"]
    assert paths(rows)==["echo"] and (folder/rows[0]["request"]["postData"]["_file"]).read_bytes()==bytes([255,0,128])
    cli("tab-select",tab)
    print("Independent API HAR and tracing, grouping, redirect timing, attachments, close and no replay passed.")


def check_route_files(cli, root):
    """A response file stays in its workspace and the handler owns one request."""
    folder=root/"responses"
    folder.mkdir()
    (folder/"local.JsOn").write_bytes(b'{"from":"fixture"}')
    (folder/"payload.bin").write_bytes(bytes([255,0,128,1]))
    (root/"outside.txt").write_text("outside")
    visits=len(Page.visits)
    result=cli("run-code",r"""async p=>{
        p.setDefaultTimeout(6000)
        const pageErrors=[],ctxErrors=[],raw=[],caught=[]
        const ctx=p.context()
        p.on("error",e=>pageErrors.push(e.message))
        ctx.on("error",e=>ctxErrors.push(e.message))
        const read=url=>p.evaluate(async url=>{
            const res=await fetch(url)
            return [res.status,res.headers.get("Content-Type"),Array.from(new Uint8Array(await res.arrayBuffer()))]
        },url)
        const blocked=url=>p.evaluate(url=>fetch(url).then(()=>"sent",()=>"aborted"),url)
        await p.route("**/local",route=>route.fulfill({path:"local.JsOn"}))
        await ctx.route("**/file",route=>route.fulfill({status:203,path:"payload.bin",headers:{"Content-Type":"application/custom"}}))
        const local=await read("/local"),file=await read("/file")
        await p.route("**/escape",async route=>{
            try{await route.fulfill({path:"../outside.txt"})}catch{caught.push("blocked")}
            try{await route.fulfill({path:"payload.bin",body:"bad"})}catch{caught.push("conflict")}
            await route.fulfill({body:"safe"})
        })
        const safe=await read("/escape")
        await p.route("**/early",()=>{throw Error("early")})
        await ctx.route("**/wide",()=>{throw Error("wide")})
        await p.route("**/later",async route=>{await route.fulfill({body:"done"});throw Error("after")})
        await p.route("**/later",async route=>{await route.fallback();throw Error("pass")})
        const failures=[await blocked("/early"),await blocked("/wide"),await read("/later")]
        const body=new Uint8Array([255,0,128,1,2,3,4,5])
        await p.route("**/echo",async(route,req)=>{
            raw.push(Array.from(req.postDataBuffer()))
            if(req.headers()["x-case"]==="fetch"){
                const r=await route.fetch()
                await route.fulfill({response:r})
            }else await route.continue()
        })
        await p.route("**/echo",route=>route.fallback({postData:body}))
        const post=kind=>p.evaluate(async kind=>{
            const r=await fetch("/echo",{method:"POST",headers:{"X-Case":kind},body:"abc"})
            return Array.from(new Uint8Array(await r.arrayBuffer()))
        },kind)
        const sent=[await post("continue"),await post("fetch")]
        await p.unrouteAll()
        await p.route("**/echo",r=>r.continue({postData:body,headers:{"X-Test":"changed"}}))
        sent.push(await post("direct"))
        return {local,file,safe,caught,failures,pageErrors,ctxErrors,raw,sent}
    }""","--browser-root=responses")["result"]
    binary=[255,0,128,1,2,3,4,5]
    assert result["local"]==[200,"application/json",list(b'{"from":"fixture"}')],result
    assert result["file"]==[203,"application/custom",[255,0,128,1]],result
    assert result["safe"][2]==list(b"safe") and result["caught"]==["blocked","conflict"],result
    assert result["failures"][:2]==["aborted","aborted"] and result["failures"][2][2]==list(b"done"),result
    assert result["pageErrors"]==["early","pass","after"] and result["ctxErrors"]==["wide"],result
    assert result["raw"]==[binary]*2 and result["sent"]==[binary]*3,result
    assert all(path not in Page.visits[visits:] for path in ["/early","/wide","/later","/file","/escape","/local"])
    err=cli("run-code",'async p=>{await p.route("**/restricted",r=>r.fulfill({path:"outside.txt"}));await p.evaluate(()=>fetch("/restricted"))}',fail=True)
    assert "browser-root" in err["error"],err
    print("Workspace file routes, isolated handler failures and byte-accurate continue, fallback and fetch passed.")


def check_normalize(cli, tab):
    """Normalize live nodes before replacing them and compare portable locators."""
    r=cli("run-code",r"""async page=>{
        const p=await page.context().newPage()
        await p.setContent('<button id="send">Submit</button><button data-testid="save">Save</button>'+
            '<input placeholder="Notes"><span data-testid="dup">Hello</span><span data-testid="dup">Bye</span>'+
            '<iframe name="child" srcdoc="<button>Inside</button>"></iframe><div id="shadow"></div>')
        await p.evaluate(()=>document.querySelector("#shadow").attachShadow({mode:"open"}).innerHTML="<button>I'm here</button>")
        const rows=[]
        for(const l of [p.locator("#send"),p.locator("button").nth(1),p.locator("input"),p.locator("span").last(),p.locator("#shadow").locator("button")]){
            const normal=await l.normalize()
            rows.push([normal.toString(),await normal.count()])
        }
        const child=p.frameLocator("iframe").locator("button")
        await child.waitFor({timeout:3500})
        const nested=await child.normalize()
        rows.push([nested.toString(),await nested.count()])
        const snap=await p.ariaSnapshot({mode:"ai"})
        const id=/button "Inside".*?ref=(f\d+e\d+)/.exec(snap)
        if(!id)throw Error('Nested reference missing')
        const ref=p.locator("aria-ref="+id[1])
        const normal=await ref.describe("test").normalize()
        await child.evaluate(el=>el.replaceWith(el.cloneNode(true)))
        let rejected=false
        try{await ref.normalize()}catch(e){rejected=true}
        rows.push([normal.toString(),await normal.count(),rejected])
        selectors.setTestIdAttribute("data-qa")
        await p.locator("input").evaluate(el=>el.setAttribute("data-qa","custom"))
        rows.push((await p.locator("input").normalize()).toString())
        let missing=false
        try{await p.getByRef("e1000").normalize()}catch(e){missing=e.message.includes("No element matching aria-ref=e1000")}
        rows.push(missing)
        await p.close()
        return rows
    }""")["result"]
    inside='locator(\'iframe[name="child"]\').contentFrame().getByRole(\'button\', { name: \'Inside\' })'
    assert r==[["getByRole('button', { name: 'Submit' })",1],["getByTestId('save')",1],["getByPlaceholder('Notes')",1],
        ["getByText('Bye')",1],["getByRole('button', { name: 'I\\'m here' })",1],[inside,1],[inside,1,True],"getByTestId('custom')",True],r
    cli("tab-select",tab)
    print("Portable frame locators, duplicate IDs, open shadow trees and stale references passed.")


def check_picker(cli, tab):
    """A trusted pick consumes one click, survives navigation and belongs to its context."""
    r=cli("run-code",r"""async page=>{
        const p=await page.context().newPage()
        p.setDefaultTimeout(8000)
        await p.setContent('<button onclick="window.clicked++">Select</button>')
        await p.evaluate(()=>window.clicked=0)
        const sel="[data-cyberhand-picker]"
        const ready=target=>target.locator(sel).waitFor({state:"attached",timeout:13000})
        const pick=target=>target.pickLocator({timeout:25000}).catch(e=>e.message)
        const pending=pick(p)
        await ready(p)
        await p.evaluate(()=>document.querySelector("button").click())
        const click=async loc=>{
            const box=await loc.boundingBox()
            await p.mouse.click(box.x+5,box.y+5)
        }
        await click(p.getByRole("button"))
        const result=await pending
        const before=await p.evaluate(()=>window.clicked)
        await result.click()
        const after=await p.evaluate(()=>window.clicked)
        const cancel=pick(p)
        await p.cancelPickLocator()
        const error=await cancel
        const esc=pick(p)
        await ready(p)
        await p.keyboard.press("Escape")
        const escaped=await esc
        const first=pick(p)
        const other=await page.context().newPage()
        const second=pick(other)
        const replaced=await first
        await p.cancelPickLocator()
        await ready(other)
        await other.close()
        const closed=await second
        const fresh=await page.context().browser().newContext()
        const sibling=await fresh.newPage()
        const one=pick(sibling)
        const two=pick(p)
        await ready(p)
        await ready(sibling)
        await sibling.cancelPickLocator()
        const independent=await one
        await fresh.close()
        await p.goto("/recorder",{timeout:18000,waitUntil:"commit"})
        const child=p.frameLocator("iframe")
        await ready(child)
        await click(child.getByRole("button"))
        const nested=await two
        const remaining=await p.locator(sel).count()+await child.locator(sel).count()
        const name=nested.toString()
        const count=typeof nested==="string"?-1:await nested.count()
        await p.close()
        return [result.toString(),before,after,error,escaped,replaced,closed,independent,name,count,remaining]
    }""")["result"]
    cancel="Locator picking was cancelled"
    assert r==["getByRole('button', { name: 'Select' })",1,2,cancel,cancel,cancel,
        "Target page, context or browser has been closed",cancel,
        'locator(\'iframe[name="other"]\').contentFrame().getByRole(\'button\', { name: \'Submit\' })',1,0],r
    cli("tab-select",tab)
    row=cli("normalize-locator","button")["result"]
    assert row["frames"]==[] and row["target"][0]["by"]=="role",row
    assert "timed out" in cli("pick-locator","--timeout=200",fail=True)["error"]
    assert cli("count","[data-cyberhand-picker]")["result"]==0
    print("Trusted picker, cancellation, replacement, contexts and cross-origin navigation passed.")


def check_trace_viewer(cli,root):
    """Serve a supplied official viewer locally. Only CyberHand drives the page."""
    if "CH_TEST_TRACE_VIEWER" not in os.environ:
        return
    from http.server import SimpleHTTPRequestHandler
    from functools import partial
    from urllib.parse import quote
    viewer=Path(os.environ["CH_TEST_TRACE_VIEWER"]).resolve(strict=True)
    assert (viewer/"index.html").is_file() and (viewer/"sw.bundle.js").is_file()
    archive=root/"official.zip"
    cli("goto","/first")
    cli("run-code",r"""async page=>{
        const t=page.context().tracing
        await t.start({title:"Local Review",screenshots:true,sources:true,snapshots:{dom:true,aria:true,screen:true}})
        await t.group("Checkout")
        await page.fill("input","viewer marker")
        await page.click("button")
        await page.evaluate(async()=>{console.log("Review message");await fetch("/bytes")})
        await t.groupEnd()
        return await t.stop({path:"official.zip"})
    }""","--browser-root=.")
    class Site(SimpleHTTPRequestHandler):
        def log_message(self,*args):
            pass
        def do_GET(self):
            if self.path.split("?")[0]!="/test.zip":
                return super().do_GET()
            data=archive.read_bytes()
            self.send_response(200)
            self.send_header("Content-Type","application/zip")
            self.send_header("Content-Length",str(len(data)))
            self.end_headers()
            self.wfile.write(data)
    with ThreadingHTTPServer(("127.0.0.1",0),partial(Site,directory=str(viewer))) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:
            base="http://127.0.0.1:"+str(server.server_port)
            cli("goto",base+"/index.html?trace="+quote(base+"/test.zip",safe=""))
            result=cli("run-code",r"""async page=>{
                await page.getByRole("tab",{name:"Source"}).click()
                await expect(page.locator("body")).toContainText("viewer marker")
                return await page.evaluate(async()=>{
                    const read=async name=>{
                        const res=await fetch("/file/"+name+location.search)
                        if(!res.ok)throw new Error("Viewer cannot load "+name)
                        return res
                    }
                    const rows=async name=>(await (await read(name)).text()).trim().split("\n").map(JSON.parse)
                    const events=await rows("trace.trace")
                    const files=[...new Set(events.map(e=>e.file).filter(Boolean))]
                    const sizes=await Promise.all(files.map(async name=>(await (await read(name)).arrayBuffer()).byteLength))
                    const network=await rows("trace.network")
                    const content=network.find(r=>r.snapshot.request.url.endsWith("/bytes")).snapshot.response.content
                    const bytes=await (await read(content._file)).arrayBuffer()
                    return [document.body.innerText.includes("Checkout"),sizes,Array.from(new Uint8Array(bytes))]
                })
            }""")["result"]
            assert result[0] and len(result[1])>=2 and min(result[1])>0 and result[2]==list(range(256)),result
        finally:
            server.shutdown()
    cli("goto","/first")
    print("Local official Trace Viewer loaded the action tree, sources, frames, ARIA and exact response bytes.")


def check_native_video(cli, root, server, origin, tab):
    """Verify the stream between screenshots and across a renderer change."""
    cli("run-code", """async page=>{
        await page.screencast.start({onFrame:()=>{}})
        throw new Error("interrupted")
    }""",fail=True)
    cli("video-stop",fail=True)
    earliest=time.time()*1000-1000
    frames, movie=cli("run-code",r"""async page=>{
        const frames=[]
        await page.evaluate(()=>document.body.style.background="white")
        await page.screencast.start({size:{width:320,height:180},fps:15,path:"live.webm",onFrame:async f=>{
            if(!frames.length)await page.title()
            frames.push([f.data[0],f.data[1],f.timestamp,f.viewportWidth,f.viewportHeight])
        }})
        await page.waitForTimeout(180)
        await page.evaluate(()=>document.body.style.background="blue")
        await page.waitForTimeout(550)
        await page.evaluate(()=>document.body.style.background="red")
        await page.waitForTimeout(240)
        return [frames,await page.screencast.stop()]
    }""","--browser-root=.")["result"]
    latest=time.time()*1000+1000
    assert len(frames)>=2 and all(f[:2]==[255,216] and f[3:]==[877,533] and
                                  earliest<=f[2]<=latest for f in frames),frames
    assert movie["frames"]>=3 and movie["bytes"]==(root/"live.webm").stat().st_size,movie
    count, ctx_movie=cli("run-code",r"""async page=>{
        const ctx=await browser.newContext({recordVideo:{dir:"clips",size:{width:256,height:144},fps:15}})
        const p=await ctx.newPage("/first")
        const v=p.video()
        let count=0
        await p.screencast.start({onFrame:()=>count++})
        await p.evaluate(()=>document.body.style.background="red")
        await p.waitForTimeout(170)
        await p.goto("/second")
        await p.screencast.stop()
        await p.evaluate(()=>document.body.style.background="yellow")
        await p.waitForTimeout(200)
        await ctx.close()
        await page.bringToFront()
        return [count,await v.saveAs("ctx.webm")]
    }""","--browser-root=.")["result"]
    assert count>0 and ctx_movie["frames"]>=2,ctx_movie
    original,=list((root/"clips").glob("*.webm"))
    assert original.read_bytes()==(root/"ctx.webm").read_bytes()
    # Use one decoder on every platform. Some inspector shells do not
    # contain a media player even when the page compositor records JPEG.
    config={"browser":{"browserName":"chromium","launchOptions":{"executablePath":os.environ["CH_TEST_BROWSER"]}}}
    (root/"decode.json").write_text(json.dumps(config),encoding="utf8")
    try:
        cli("open",origin+"/first","--config=decode.json",owner="decoder")
        for name, size in (("live",[320,180]),("ctx",[256,144])):
            server.movie=root/(name+".webm")
            decoded=cli("run-code",r"""async page=>await page.evaluate(async()=>{
                const v=document.createElement("video")
                v.muted=true
                v.src=URL.createObjectURL(await (await fetch("/movie")).blob())
                await new Promise((yes,no)=>{v.onloadeddata=yes;v.onerror=()=>no(new Error(v.error.message))})
                const ctx=document.createElement("canvas").getContext("2d")
                const pixels=[]
                const sample=()=>{ctx.drawImage(v,0,0,8,8);pixels.push([...ctx.getImageData(4,4,1,1).data])}
                sample()
                for(let i=1;i<=12;i++){
                    const time=i/12
                    await new Promise((yes,no)=>{
                        v.onseeked=yes
                        v.onerror=()=>no(new Error(v.error.message))
                        v.currentTime=Math.min(v.duration-.025,time*v.duration)
                    })
                    sample()
                }
                URL.revokeObjectURL(v.src)
                return [v.videoWidth,v.videoHeight,pixels]
            })""",owner="decoder")["result"]
            assert decoded[:2]==size,decoded
            pixels=decoded[2]
            r,g,b,_=pixels[-1]
            if name=="live":
                assert any(r<45 and b>200 for r,g,b,_ in pixels[1:-1]),decoded
                assert r>200 and g<45 and b<45,decoded
            else:
                assert min(r,g)>200 and b<45,decoded
    finally:
        cli("close-all",owner="decoder")
    cli("tab-select",tab)
    cli("goto","/first")
    print("Native screencast restart, frame callbacks, decoded intermediate paint and context video after navigation passed.")


def check_persistent_context(cli, root, config, engine):
    """A session ID can change without changing the controller's data directory."""
    (root/"home").mkdir(exist_ok=True)
    (root/"home"/"browser.jsonc").write_text(json.dumps({"presets":{"qa":config}}),encoding="utf8")
    script=r"""async p=>{
        const engine=({chromium,firefox,webkit})["ENGINE"]
        const opts={preset:"qa",viewport:{width:648,height:352}}
        const ctx=await engine.launchPersistentContext("qa-store",opts)
        const b=ctx.browser()
        const page=ctx.pages()[0]
        await page.goto("/first")
        const start=await page.evaluate(()=>{const before=localStorage.getItem("stamp");localStorage.setItem("stamp","saved");return [innerWidth,before]})
        let conflict=false
        try{await engine.launchPersistentContext("qa-store",opts)}catch(e){conflict=e.message.includes("in use")}
        const first=[b.id(),b.browserType().name(),b.contexts().length,ctx===page.context(),b.contexts()[0]===ctx,ctx.backgroundPages().length]
        await ctx.close()
        const second=await engine.launchPersistentContext("qa-store",opts)
        const name=second.browser().id()
        const next=await second.pages()[0]
        await next.goto("/first")
        const stored=await next.evaluate(()=>localStorage.getItem("stamp"))
        await second.close()
        const empty=await engine.launchPersistentContext("",opts)
        const fresh=empty.pages()[0]
        await fresh.goto("/first")
        const isolated=await fresh.evaluate(()=>localStorage.getItem("stamp"))
        await empty.close()
        return [start,first,conflict,ctx.isClosed(),page.isClosed(),b.isConnected(),name!==first[0],stored,isolated]
    }""".replace("ENGINE",engine)
    r=cli("run-code",script)["result"]
    assert r[0]==[648,None] and r[1][1:]==[engine,1,True,True,0],r
    assert r[2:]==[True,True,True,False,True,"saved",None],r
    script=r"""async page=>{
        const engine=({chromium,firefox,webkit})["ENGINE"]
        const instance=await engine.launch({preset:"qa"})
        const before=instance.contexts().length
        const p=await instance.newPage({viewport:{width:600,height:472}})
        const ctx=p.context()
        const events=[]
        ctx.on("close",()=>events.push("context"))
        p.on("close",()=>events.push("page"))
        let blocked=false
        try{await ctx.newPage()}catch(e){blocked=e.message.includes("multi-page")}
        const length=instance.contexts().length
        await p.close()
        await p.close()
        const state=[before,length,instance.contexts().length,p.isClosed(),ctx.isClosed(),events,blocked]
        await instance.close()
        return state
    }""".replace("ENGINE",engine)
    r=cli("run-code",script)["result"]
    assert r==[0,1,0,True,True,["page","context"],True],r
    denied=cli("run-code",'async p=>await '+engine+'.launch({preset:"qa",executablePath:"bad"})',fail=True)
    assert "explicit host configuration" in denied["error"],denied
    denied=cli("run-code",'async p=>await '+engine+'.launchPersistentContext("../outside",{preset:"qa"})',fail=True)
    assert "profile name" in denied["error"],denied
    print("Reusable named profiles, temporary contexts, instance replacement, exclusive access and page-owned cleanup passed.")


def check_context_debugger(cli, start, root):
    """A paused action must yield to this program and to other controllers."""
    code=r"""async (page,line)=>{
        const dbg=page.context().debugger
        const button=page.locator("button")
        const other=await browser.newPage()
        await page.bringToFront()
        await page.setContent('<button onclick="this.textContent=Number(this.textContent)+1">0</button>')
        const rows=[]
        const calls=[]
        const blocked=async fn=>{try{await fn();return false}catch(e){return e.message}}
        const wait=()=>dbg.waitForEvent("pausedstatechanged",{timeout:3000})
        const gate=async fn=>{
            const pending=fn()
            await wait()
            const details=dbg.pausedDetails()
            rows.push([details.title,details.location,await button.textContent()])
            return {pending}
        }
        rows.push(dbg.pausedDetails(),await blocked(()=>dbg.resume()),await blocked(()=>dbg.next()))
        await dbg.requestPause()
        await other.title()
        await page._wrapApiCall(()=>page.title(),{internal:true})
        const first=await gate(()=>button.click())
        rows.push(await blocked(()=>dbg.requestPause()))
        dbg.on("apicallsupdated",updates=>{
            for(const c of updates)calls.push([c.id,c.title,c.status,c.location.line,c.actionPoint?.x,c.error,c.newLogEntries.length])
        })
        await dbg._enable()
        await Promise.all([dbg.next(),wait(),first.pending])
        const second=await gate(()=>page.click("button"))
        const source=dbg.pausedDetails().location
        await dbg.runTo({file:source.file,line})
        await second.pending
        await page.content()
        const third=await gate(()=>button.click())
        await Promise.all([dbg.resume(),wait(),third.pending])
        const pause=await gate(()=>page.pause())
        await dbg.resume()
        await pause.pending
        rows.push(dbg.pausedDetails())
        await page._wrapApiCall(()=>page.click("button"),{internal:true})
        await page.click("input",{timeout:200}).catch(()=>{})
        await other.close()
        return [rows,calls,await button.textContent()]
    }"""
    def line(prefix):
        return next(i for i,s in enumerate(code.splitlines(),1) if prefix in s)
    rows,calls,value=cli("run-code",code,"--arg="+str(line("const third=")))["result"]
    assert rows[0] is None and all(rows[1:3]) and rows[4] and rows[-1] is None,rows
    for index,label,source,count in [(3,"Click","const first=","0"),(5,"Click","const second=","1"),
                                       (6,"Click","const third=","2"),(7,"Pause","const pause=","3")]:
        title,loc,before=rows[index]
        assert label in title and loc["line"]==line(source) and loc["file"]=="run.js" and loc["column"]>0,rows
        assert before==count,rows
    clicks=[row for row in calls if row[1]=="Click"]
    assert [r[2] for r in clicks if r[0]==clicks[0][0]]==["running","success"],clicks
    assert len({r[0] for r in clicks})==4 and clicks[-1][2]=="error" and clicks[-1][5],clicks
    assert all(r[6]>0 for r in clicks) and any(isinstance(r[4],(int,float)) for r in clicks),clicks
    assert value=="4",value

    # The Rust dashboard and the local debugger share the same pause.
    # A user step must run the original command exactly once, then stop
    # at the next line even if the selected tab changes while suspended.
    (root/"context-debug.js").write_text("""async page=>{
        const dbg=page.context().debugger
        await dbg.requestPause()
        await page.locator("button").click()
        return await page.locator("button").textContent()
    }""",encoding="utf8")
    process=start("run-code","--filename=context-debug.js")
    def wait_for_pause(line):
        for _ in range(100):
            row=cli("debug-status")["result"]
            if row["paused"]:
                assert row["line"]==line and row["file"]=="context-debug.js",row
                return row
            if process.poll() is not None:
                raise AssertionError(process.communicate())
            time.sleep(.03)
        raise AssertionError(row)
    try:
        first=wait_for_pause(4)
        assert first["action"]=="click",first
        cli("step-over","--pause-id="+first["pauseId"])
        second=wait_for_pause(5)
        assert first["pauseId"]!=second["pauseId"] and first["tab"]==second["tab"]
        cli("resume","--pause-id="+second["pauseId"])
        result,err=process.communicate(timeout=6)
        assert not err and json.loads(result)["result"]=="5",(result,err)
    finally:
        if process.poll() is None:
            start("resume").communicate(timeout=5)
    cli("goto","/first")
    print("Context debugger events, run-to location, live API calls, stepping and external resume passed.")


def check_chromium_tracing(cli, root):
    """Check the original DevTools JSON, including file and JS byte parity."""
    folder=root/"performance"
    folder.mkdir()
    opts=["--browser-root=performance"]
    cli("run-code",'async p=>browser.startTracing(p,{path:"x.json"})',fail=True)
    cli("run-code",'async p=>browser.startTracing(p,{path:"../denied/data.json"})',*opts,fail=True)
    assert not (root/"denied").exists()
    # Abandon a live recorder. Its attachment must retire before a new
    # run claims the same process-wide Chromium resource.
    cli("run-code",r"""async p=>{
        await browser.startTracing(p,{path:"discard.json"})
        throw new Error("discard")
    }""",*opts,fail=True)
    assert not (folder/"discard.json").exists()
    r=cli("run-code",r"""async p=>{
        const path="one/two/trace.json"
        const blocked=async fn=>{try{await fn();return false}catch(e){return e.message}}
        const second=await p.context().newPage()
        await p.bringToFront()
        await browser.startTracing(p,{path,categories:["-*","blink.user_timing"]})
        const duplicate=await blocked(()=>browser.startTracing(second))
        await p.evaluate(()=>{performance.mark("mark-from-user")})
        const data=await browser.stopTracing()
        const inactive=await blocked(()=>browser.stopTracing())
        const exists=await blocked(()=>browser.startTracing(p,{path}))
        await second.setContent('<input type=file>')
        await second.locator("input").setInputFiles(path)
        // Compare every byte to the authorized file, without having
        // to serialize an entire trace as the script return value.
        await second.evaluate(async()=>{
            window.fileBytes=new Uint8Array(await document.querySelector("input").files[0].arrayBuffer())
        })
        const equal=await second.evaluate(()=>fileBytes.length)===data.length
        for(let offset=0;offset<data.length;offset+=32768){
            const same=await second.evaluate(({offset,encoded})=>{
                const block=atob(encoded)
                for(let i=0;i<block.length;i++)if(fileBytes[offset+i]!==block.charCodeAt(i))return false
                return true
            },{offset,encoded:data.slice(offset,offset+32768).toBase64()})
            if(!same)throw new Error("different trace bytes")
        }
        await second.close()
        await p.bringToFront()
        return [data instanceof Uint8Array,equal,data.length,data.toString().includes("mark-from-user"),duplicate,inactive,exists]
    }""",*opts)["result"]
    raw=(folder/"one"/"two"/"trace.json").read_bytes()
    assert r[:4]==[True,True,len(raw),True] and all(r[4:]),r
    assert any(e["name"]=="mark-from-user" for e in json.loads(raw)["traceEvents"])
    r=cli("run-code",r"""async p=>{
        await browser.startTracing()
        await p.goto("/first")
        const data=await browser.stopTracing()
        await browser.startTracing(p,{screenshots:true,path:"frames.json"})
        await p.evaluate(()=>new Promise(resolve=>{
            let i=0
            const frame=()=>{
                document.body.style.background=i%2?"#008c82":"#ffd21e"
                if(++i<20)requestAnimationFrame(frame)
                else resolve(true)
            }
            requestAnimationFrame(frame)
        }))
        const timeline=await browser.stopTracing()
        return [data.toString().includes("traceEvents"),timeline.length]
    }""",*opts)["result"]
    raw=(folder/"frames.json").read_bytes()
    assert r==[True,len(raw)],r
    assert any("screenshot" in e["cat"] for e in json.loads(raw)["traceEvents"])
    print("Chromium traces, custom marks, screenshots, byte equality, cancellation and scoped paths passed.")


def check_cdp_sessions(cli, origin):
    """Session attachment and discovery must not duplicate ordinary tabs."""
    r=cli("run-code",r"""async p=>{
        const log=[]
        const client=await p.context().newCDPSession(p)
        await client.send("Runtime.enable")
        const data=await client.send("Runtime.evaluate",{expression:"window.cdpProbe=21; window.cdpProbe*2",returnByValue:true})
        log.push(data.result.value,await p.evaluate(()=>window.cdpProbe))
        const events=[]
        client.on("Network.requestWillBeSent",e=>{if(e.type==="Document")events.push(e.request.url)})
        await client.send("Network.enable")
        await p.goto("/cdp-event")
        await client.send("Network.disable")
        await p.goto("/first")
        log.push(events)
        let closed=0
        client.on("close",s=>{if(s===client)closed++})
        await client.detach()
        log.push(closed)
        const browserClient=await browser.newBrowserCDPSession()
        log.push((await browserClient.send("Browser.getVersion")).product)
        const created=[]
        browserClient.on("Target.targetCreated",e=>created.push(e.targetInfo.type))
        await browserClient.send("Target.setDiscoverTargets",{discover:true})
        const more=await browser.newPage()
        await more.close()
        log.push(created.filter(x=>x==="page").length)
        await browserClient.detach()
        await p.bringToFront()
        return log
    }""")
    result=r["result"]
    assert result[:4]==[42,21,[origin+"/cdp-event"],1],result
    assert result[4] and result[5]>=2,result
    r=cli("run-code",r"""async page=>{
        const rows=[]
        const ctx=await browser.newContext()
        const p=await ctx.newPage("/cdp")
        const client=await ctx.newCDPSession(p.mainFrame())
        const b=await ctx.newCDPSession(p)
        const blocked=async(fn)=>{try{await fn();return false}catch(e){return e.message}}
        const evalData={expression:"new Promise(()=>{})",awaitPromise:true}
        const start=Date.now()
        try{await client.send("Runtime.evaluate",evalData,{timeout:220})}catch(e){
            rows.push([e.name,e.message,e instanceof errors.TimeoutError,Date.now()-start])
        }
        const controller=new AbortController()
        const reason=new Error("cancelled")
        const call=client.send("Runtime.evaluate",evalData,{signal:controller.signal}).catch(e=>[e.name,e.cause===reason])
        await p.waitForTimeout(80)
        controller.abort(reason)
        rows.push(await call)
        const parsed=[]
        await client.send("Runtime.enable")
        await client.send("Debugger.enable")
        await p.coverage.startJSCoverage()
        await p.coverage.stopJSCoverage()
        client.on("Debugger.scriptParsed",event=>{if(["sample-cdp.js","raw-cdp.js"].includes(event.url))parsed.push(event.url)})
        await p.evaluate("42\n//# sourceURL=sample-cdp.js")
        const globalObject=await client.send("Runtime.evaluate",{expression:"window"})
        await client.send("Runtime.callFunctionOn",{
            objectId:globalObject.result.objectId,
            functionDeclaration:"function(){ return 33 }\n//# sourceURL=raw-cdp.js\n"
        })
        rows.push(parsed,await client.send("Runtime.evaluate",{expression:"1+2"}))
        await p.setContent("<iframe name=same srcdoc='<p>frame</p>'></iframe>")
        rows.push(await blocked(()=>ctx.newCDPSession(p.frames()[1])))
        rows.push(await blocked(()=>ctx.newCDPSession(ctx)))
        rows.push(await blocked(()=>ctx.newCDPSession(page)))
        rows.push(await blocked(()=>b.send("ThisCommand.DoesNotExist")))
        rows.push(await blocked(()=>b.send("Target.getTargets")))
        const closures=[]
        b.on("close",s=>closures.push(s===b))
        client.on("close",s=>closures.push(s===client))
        const pending=blocked(()=>client.send("Runtime.evaluate",evalData,{timeout:3200}))
        await p.close()
        rows.push(await pending,closures,await blocked(()=>b.detach()),await blocked(()=>b.send("Runtime.enable")))
        await ctx.close()
        await page.bringToFront()
        return rows
    }""")
    rows=r["result"]
    assert rows[0][0]=="TimeoutError" and rows[0][2] and "Timeout 220ms exceeded" in rows[0][1],rows
    assert 190<=rows[0][3]<3000 and rows[1:3]==[["AbortError",True],["sample-cdp.js","raw-cdp.js"]],rows
    assert rows[3]["result"]["value"]==3 and "separate CDP session" in rows[4],rows
    assert all("Page or Frame" in error for error in rows[5:7]),rows
    assert "ThisCommand.DoesNotExist" in rows[7] and "Target.getTargets" in rows[8],rows
    closed="Target page, context or browser has been closed"
    assert rows[9:]==[closed,[True,True],closed,closed],rows
    r=cli("run-code",r"""async p=>{
        const rows=[]
        const ctx=await browser.newContext()
        const tab=await ctx.newPage("/recorder")
        const frame=tab.frame("other")
        const child=await ctx.newCDPSession(frame)
        rows.push((await child.send("Runtime.evaluate",{expression:"location.hostname"})).result.value)
        await child.detach()
        const request=await ctx.newCDPSession(tab)
        const all=[]
        request.on("event",event=>all.push(event.method))
        await request.send("Network.enable")
        const event=request.waitForEvent("Network.requestWillBeSent",{timeout:1500,predicate:e=>e.request.url.endsWith("/headers")})
        await tab.evaluate(()=>fetch("/headers").then(r=>r.text()))
        rows.push((await event).request.url,all.includes("Network.requestWillBeSent"))
        await request.send("Fetch.enable",{patterns:[{urlPattern:"*/intercept"}]})
        request.on("Fetch.requestPaused",async({requestId})=>{
            await request.send("Fetch.fulfillRequest",{requestId,responseCode:200,body:"b2s="})
        })
        rows.push(await tab.evaluate(()=>fetch("/intercept").then(r=>r.text())))
        await request.detach()
        await ctx.close()
        await p.bringToFront()
        return rows
    }""")
    assert r["result"]==["localhost",origin+"/headers",True,"ok"],r
    # Ending a script without explicitly detaching must remove its Fetch
    # interceptor before the same tab is handed to the next interpreter.
    cli("run-code",r"""async p=>{
        const client=await p.context().newCDPSession(p)
        await client.send("Fetch.enable",{patterns:[{urlPattern:"*/headers"}]})
        throw new Error("end script")
    }""",fail=True)
    assert cli("eval",'fetch("/headers").then(r=>r.status)',"--timeout=3000")["result"]==200
    print("Independent CDP sessions, events, frames, timeout, abort, pending calls and disposal passed.")


def check_cdp_files(cli, root):
    # More than two CDP blocks, including every non-text byte. The
    # remote transfer and native path must appear as the same files.
    raw=bytes(range(256))*3201
    (root/"multi.bin").write_bytes(raw)
    (root/"empty.txt").write_bytes(b"")
    for local in (False,True):
        result=cli("run-code",r"""async (p,local)=>{
            const b=await chromium.connectOverCDP({preset:"local",noDefaults:true,isLocal:local})
            try{
                const ctx=await b.newContext()
                const page=await ctx.newPage()
                await page.setContent('<input type=file multiple><button>Target</button>')
                await page.evaluate(()=>{
                    const zone=document.querySelector("button")
                    zone.ondragover=e=>e.preventDefault()
                    zone.ondrop=e=>{window.drop=[...e.dataTransfer.files].map(x=>[x.name,x.size])}
                })
                const field=page.locator("input")
                await field.setInputFiles(["multi.bin","empty.txt"])
                const check=()=>field.evaluate(async node=>{
                    const [first,second]=node.files
                    const bytes=new Uint8Array(await first.arrayBuffer())
                    return [first.name,first.size,bytes.every((n,i)=>n===(i%256)),second.name,second.type,second.size]
                })
                const initial=await check()
                let blocked=false
                try{await field.setInputFiles(["empty.txt","../blocked.bin"])}catch{blocked=true}
                const after=await check()
                await page.locator("button").drop({files:"multi.bin"})
                const drop=await page.evaluate(()=>window.drop)
                await field.setInputFiles([])
                const left=await field.evaluate(node=>node.files.length)
                await ctx.close()
                return [initial,after,blocked,drop,left]
            }finally{await b.close()}
        }""","--browser-root=.","--arg="+json.dumps(local))["result"]
        expected=["multi.bin",len(raw),True,"empty.txt","text/plain",0]
        assert result==[expected,expected,True,[["multi.bin",len(raw)]],0],(local,result)
    print("Remote CDP byte transfer, local paths, empty files, drop and denied replacement passed.")


def check_cdp_downloads(cli,root,origin):
    """A shared profile has one download policy. Private contexts do not."""
    denied=cli("-s","busy","attach","--preset=local","--is-local",fail=True)
    assert "noDefaults" in denied["error"],denied
    fetch=r"""async page=>{
        const pending=page.waitForEvent("download")
        await page.evaluate(()=>{const a=document.createElement("a");a.href="/bytes";a.download="copy.bin";a.click()})
        const download=await pending
        return [download.id(),await download.path()]
    }"""
    entries=[]
    try:
        for owner in ("one","two"):
            def own(*args,**options):
                return cli("-s","shared",*args,owner=owner,**options)
            options=["--downloads-path=separate"] if owner=="two" else []
            own("attach","--preset=local","--is-local","--no-defaults","--artifacts-dir=items",*options)
            own("downloads",fail=True)
            own("tab-new",origin+"/first","--isolated-context=qa")
            guid,path=own("run-code",fetch)["result"]
            file=Path(path)
            assert file.name==guid and file.read_bytes()==bytes(range(256)),file
            assert file.parent.parent.samefile(root/("items" if owner=="one" else "separate")),file
            assert [x["id"] for x in own("downloads")["result"]]==[guid]
            if entries:
                own("download-read",entries[0][0],"--offset=0",fail=True)
            entries.append((guid,file))
        original=cli("-s","source","run-code",fetch)["result"]
        assert Path(original[1]).read_bytes()==bytes(range(256)),original
        for owner in ("one","two"):
            result=cli("-s","shared","downloads",owner=owner)["result"]
            assert len(result)==1 and result[0]["id"]!=original[0],result
        cli("-s","shared","context-close","qa",owner="one")
        assert not entries[0][1].exists() and entries[1][1].exists(),entries
    finally:
        for owner in ("one","two"):
            cli("close-all",owner=owner)
    assert not entries[1][1].exists()
    for path in ("denied","../denied"):
        denied=cli("run-code",r"""async (page,path)=>{
            return await chromium.connectOverCDP({preset:"local",noDefaults:true,isLocal:true,artifactsDir:path})
        }""","--arg="+json.dumps(path),*(["--browser-root=."] if path.startswith("..") else []),fail=True)
        assert "workspace" in denied["error"] or "browser-root" in denied["error"] or "traversal" in denied["error"],denied
    assert not (root/"denied").exists()
    result=cli("run-code",r"""async (page,origin)=>{
        const b=await chromium.connectOverCDP({preset:"local",noDefaults:true,isLocal:true,artifactsDir:"outputs/team"})
        try{
            const ctx=await b.newContext({recordVideo:{size:{width:240,height:128}}})
            const doc=await ctx.newPage(origin+"/first")
            await doc.evaluate(()=>document.body.style.background="blue")
            const video=doc.video()
            const path=await video.path()
            await ctx.close()
            return path
        }finally{await b.close()}
    }""","--arg="+json.dumps(origin),"--browser-root=.")["result"]
    assert Path(result).parent.samefile(root/"outputs/team") and Path(result).stat().st_size>50,result
    print("CDP default policy protection, private downloads, cleanup and scoped video artifacts passed.")


def check_android(cli, root):
    """A local ADB fixture routes just one socket to a temporary browser."""
    import select
    import socket
    import socketserver

    (root/"home").mkdir(exist_ok=True)
    cli("-s","phone","open","/first","--config=browser.json","--profile=android-test")
    port,path=(root/"android-test"/"DevToolsActivePort").read_text().splitlines()[:2]
    view="webview_devtools_remote_425"
    expected=b"fixture\n"
    payload=b"a"*65537
    package=b"package"
    seen=[]
    opened=False
    launched=None
    failed=[]
    calls=[]
    class Adb(socketserver.StreamRequestHandler):
        def handle(self):
            try:
                self.dialogue()
            except (ConnectionResetError, BrokenPipeError):
                pass
            except Exception as error:
                failed.append(str(error))
                raise

        def request_text(self):
            size=int(self.rfile.read(4),16)
            return self.rfile.read(size).decode()

        def dialogue(self):
            nonlocal opened, launched
            command=self.request_text()
            if command=="host:track-devices-l":
                data=b"other device transport_id:1\nfixture device model:Test transport_id:234\n"
                self.wfile.write(b"OKAY%04x"%len(data)+data)
                self.rfile.read(1)
                return
            if command=="host:devices":
                data=b"fixture\tdevice\n"
                self.wfile.write(b"OKAY%04x"%len(data)+data)
                return
            assert command in ("host:transport-id:234","host:transport:fixture"),command
            self.wfile.write(b"OKAY")
            command=self.request_text()
            seen.append(command)
            self.wfile.write(b"OKAY")
            if command in ("exec:getprop ro.product.model","shell:getprop ro.product.model"):
                self.wfile.write(b"Mobile test\n")
            elif command in ("exec:cat /proc/net/unix","shell:cat /proc/net/unix | grep webview_devtools_remote"):
                if opened:
                    self.wfile.write(("0000: 0000 0000 00010000 0001 01 98 @"+view+"\n").encode())
            elif command=="exec:ps -A -o PID,NAME":
                self.wfile.write(b"PID NAME\n425 example.app\n")
            elif command=="shell:ps -A | grep 425":
                self.wfile.write(b"u0_a1 425 1 example.app\n")
            elif command in ("exec:fixture","shell:fixture"):
                opened=True
                self.wfile.write(expected)
            elif command.startswith("exec:file=$(mktemp "):
                size=int(re.search(r"head -c (\d+)",command)[1])
                assert self.rfile.read(size).startswith(b"dex\n")
                self.wfile.write(b"CHUI1\n")
                label="Name"
                while True:
                    header=self.rfile.read(4)
                    if not header:
                        return
                    msg=json.loads(self.rfile.read(int.from_bytes(header,"big")))
                    calls.append(msg)
                    result=True
                    if msg["op"]=="configure":
                        assert msg["packages"]==["example.app"]
                    elif msg["op"]=="tree":
                        base=dict(pkg="example.app",bounds=dict(x=1,y=3,width=40,height=42),
                                  enabled=True,clickable=True,scrollable=True,checkable=False,checked=False,
                                  focusable=True,focused=False,selected=False,longClickable=False,desc="")
                        result=[dict(base,parent=-1,clazz="List",text="",res="root"),
                                dict(base,parent=0,clazz="Edit",text=label,res="name")]
                    elif msg["op"]=="fill":
                        assert msg["node"]==1
                        label=msg["text"]
                    elif msg["op"]=="press":
                        assert msg["key"] in ("KEYCODE_ENTER","KEYCODE_DPAD_DOWN")
                    elif msg["op"]=="touch":
                        assert len(msg["points"]) in (1,2)
                    else:
                        assert msg["op"]=="type",msg
                    reply=json.dumps({"result":result}).encode()
                    self.wfile.write(len(reply).to_bytes(4,"big")+reply)
            elif command in ("exec:screencap -p","shell:screencap -p"):
                self.wfile.write(b"\x89PNG\r\n\x1a\n")
            elif command=="shell:echo":
                self.wfile.write(self.rfile.readline())
                self.rfile.read(1)
            elif command=="sync:":
                def size():
                    return int.from_bytes(self.rfile.read(4),"little")
                assert self.rfile.read(4)==b"SEND"
                assert self.rfile.read(size())==b"/data/local/tmp/test,420"
                data=b""
                while True:
                    tag=self.rfile.read(4)
                    n=size()
                    if tag==b"DONE":
                        break
                    assert tag==b"DATA" and n<=65536
                    data+=self.rfile.read(n)
                assert data==payload
                self.wfile.write(b"OKAY\0\0\0\0")
            elif command=="exec:cmd package install -t -S 7":
                assert self.rfile.read(7)==package
                self.wfile.write(b"Success\n")
            elif command.startswith("exec:file=/data/local/tmp/chrome-command-line"):
                assert "set -C" in command and "force-stop" not in command and "-p com.android.chrome " in command
                assert "--proxy-server=http://127.0.0.1:9999" in command
                launched=re.search(r"--remote-debugging-socket-name=(cyberhand_[a-f0-9]+_devtools_remote)",command)[1]
                self.wfile.write(b"CYBERHAND_STARTED\n")
            elif command=="localabstract:"+view or (launched and command=="localabstract:"+launched):
                line=self.rfile.readline()
                assert line==b"GET /devtools/browser HTTP/1.1\r\n",line
                with socket.create_connection(("127.0.0.1",int(port))) as chrome:
                    chrome.sendall(("GET "+path+" HTTP/1.1\r\n").encode())
                    while True:
                        header=self.rfile.readline()
                        chrome.sendall(header)
                        if header==b"\r\n":
                            break
                    while True:
                        ready=select.select([chrome,self.request],[],[],30)[0]
                        if not ready:
                            return
                        for source in ready:
                            data=source.recv(65536)
                            if not data:
                                return
                            (self.request if source is chrome else chrome).sendall(data)
            else:
                raise AssertionError(command)

    work=root/"mobile"
    work.mkdir()
    (work/"input.txt").write_bytes(payload)
    with socketserver.ThreadingTCPServer(("127.0.0.1",0),Adb) as adb:
        adb.daemon_threads=True
        threading.Thread(target=adb.serve_forever,daemon=True).start()
        preset={"serial":"fixture","port":adb.server_address[1],"shell":["fixture"],"open":["shell:echo"],
                "browser":{"proxy":{"server":"127.0.0.1:9999"}},"webViews":["example.app"],"ui":["example.app"],"screenshot":True,"push":["/data/local/tmp/test"],
                "installApks":{hashlib.sha256(package).hexdigest():["-t"]}}
        (root/"home"/"browser.jsonc").write_text(json.dumps({"presets":{"android":{"android":preset,"androidServer":{}}}}),encoding="utf8")
        try:
            data=cli("--browser-root=mobile",r"""
                const [d]=await _android.devices()
                const denied=[]
                for(const op of [()=>_android.devices({port:2}),()=>d.shell("other"),()=>d.open("shell:other"),
                    ()=>d.installApk(new Uint8Array([1])),()=>d.push("input.txt","/data/local/tmp/other"),
                    ()=>d.launchBrowser({args:["--x"]}),()=>d.launchBrowser({pkg:"other.app"}),
                    ()=>d.launchBrowser({proxy:{server:"127.0.0.1:1"}}),()=>d.screenshot({path:"../escape.png"})]){
                    try{await op()}catch(e){denied.push(e.message)}
                }
                const target={res:"name",clazz:/edit/i}
                const ready=d.wait({text:"changed"},{timeout:2500})
                await d.fill(target,"changed")
                await ready
                await d.wait({text:"Name"},{state:"gone"})
                if((await d.info({hasChild:{selector:target}})).children[0].text!=="changed")throw Error("child")
                if((await d.snapshot()).res!=="root")throw Error("snapshot")
                try{await d.wait({text:"absent"},{timeout:50})}catch(error){if(error.name==="TimeoutError")denied.push(error.message)}
                await d.input.type("tap")
                await d.input.press("DialDown")
                await d.press(target,"Enter")
                await d.tap(target,{duration:1})
                await d.swipe(target,"left",0.5,{speed:3000})
                await d.pinchOpen(target,0.7)
                await d.input.swipe({x:1,y:2},[{x:3,y:5},{x:8,y:13}],2)
                try{await d.tap(target,{duration:900,timeout:120})}catch(error){if(error.name==="TimeoutError")denied.push(error.message)}
                const prior=d.webViews().length, pending=d.webView({pkg:"example.app"},{timeout:5000})
                const output=await d.shell("fixture")
                const v=await pending, page=await v.page()
                await page.setContent('<button onclick="this.innerText=1">Tap</button>')
                await page.getByRole("button").click()
                const value=await page.getByRole("button").innerText()
                await page.context().close()
                const ctx=await d.launchBrowser({colorScheme:"dark",baseURL:"https://example.test/"})
                try{await d.launchBrowser()}catch(e){denied.push(e.message)}
                const dark=await ctx.pages()[0].evaluate(()=>matchMedia("(prefers-color-scheme:dark)").matches)
                await ctx.close()
                const image=await d.screenshot({path:"device.png"})
                await d.push("input.txt","/data/local/tmp/test")
                await d.installApk(new TextEncoder().encode("package"),{args:["-t"]})
                const socket=await d.open("shell:echo")
                await socket.write(new TextEncoder().encode("echo\n"))
                const echoed=await new Promise(resolve=>socket.once("data",b=>resolve(b.toString())))
                await socket.close()
                let closed=0
                d.on("close",()=>{closed++})
                const same=(await _android.devices())[0]===d
                await d.close()
                await d.close()
                return [d.serial(),d.model(),prior,v.pkg(),v.pid(),output.toString(),value,image.length,echoed,same,closed,dark,denied]
            """,entry="run")["result"]
            assert data[:12]==["fixture","Mobile test",0,"example.app",425,"fixture\n","1",8,"echo\n",True,1,True],data
            assert len(data[-1])==12 and not failed,(data,failed)
            assert (work/"device.png").read_bytes()==b"\x89PNG\r\n\x1a\n"
            assert cli('return (await _android.devices())[0].serial()',entry="run")["result"]=="fixture"
            assert cli('return (await _android.devices())[0].serial()',entry="run")["result"]=="fixture"
            actions=[m["action"] for m in calls if m["op"]=="touch"]
            assert actions[-1]==0 and actions.count(0)==actions.count(1)+1,actions
            assert 261 in actions and 262 in actions and actions.index(261)<actions.index(262),actions
            assert "exec:other" not in seen and "shell:other" not in seen
            owned=cli("--browser-root=mobile",r"""
                const server=await _android.launchServer()
                const d=await _android.connect(server.wsEndpoint(),{timeout:4000})
                const denied=[]
                try{
                    for(const op of [()=>d.shell("other"),()=>d.open("shell:other"),
                        ()=>_android.connect(server.wsEndpoint()),()=>_android.connect("ws://127.0.0.1:2/untrusted")]){
                        try{await op()}catch(error){denied.push(error.message)}
                    }
                    const page=await d.webViews()[0].page()
                    await page.setContent('<button onclick="this.textContent=7">Go</button>')
                    await page.getByRole("button").click()
                    const ctx=await d.launchBrowser({colorScheme:"dark"})
                    const sizes=[ctx.pages().length,page.context().pages().length]
                    const value=await page.locator("button").textContent()
                    await page.context().close()
                    const dark=await ctx.pages()[0].evaluate(()=>matchMedia("(prefers-color-scheme:dark)").matches)
                    await ctx.close()
                    await d.fill({res:"name"},"Remote")
                    const found=await d.info({hasChild:{selector:{text:/remote/i}}},{timeout:3000})
                    await d.wait({text:"Name"},{state:"gone",timeout:3000})
                    await d.input.swipe({x:1,y:2},[{x:4,y:7}],2)
                    const stream=await d.open("shell:echo")
                    await stream.write(new TextEncoder().encode("wire\n"))
                    const result=await new Promise(resolve=>stream.once("data",b=>resolve(b.toString())))
                    await stream.close()
                    await d.push("input.txt","/data/local/tmp/test")
                    await d.installApk(new TextEncoder().encode("package"))
                    const image=await d.screenshot()
                    await d.close()
                    const next=await _android.connect(server.wsEndpoint(),{timeout:3500})
                    const text=(await next.shell("fixture")).toString()
                    await next.close()
                    return [sizes,value,dark,found.children[0].text,result,image.length,text,denied]
                }finally{
                    await d.close()
                    await server.close()
                }
            """,entry="run")["result"]
            assert owned[:7]==[[1,1],"7",True,"Remote","wire\n",8,"fixture\n"] and len(owned[7])==4,owned
            assert not failed,failed
            print("CyberHand Android client, context isolation and reconnect passed.")
            if os.environ.get("CH_TEST_PLAYWRIGHT_CORE"):
                # Use the official client solely as an interoperability
                # peer. A local test service passes it the ephemeral URL.
                peer=r"""
                    const { _android }=require(process.env.CH_TEST_PLAYWRIGHT_CORE)
                    ;(async()=>{
                        const device=await _android.connect(process.argv[1],{timeout:5000})
                        try{
                            const v=await device.webView({pkg:"example.app"},{timeout:1500})
                            const page=await v.page()
                            await page.setContent('<button onclick="this.textContent=42">Go</button>')
                            await page.getByRole("button").click()
                            const value=await page.locator("button").textContent()
                            await page.context().close()
                            const context=await device.launchBrowser({colorScheme:"dark"})
                            const dark=await context.pages()[0].evaluate(()=>matchMedia("(prefers-color-scheme:dark)").matches)
                            await context.close()
                            await device.fill({res:"name"},"Peer",{timeout:3000})
                            const info=await device.info({text:/Peer/})
                            const socket=await device.open("shell:echo")
                            const reply=new Promise(resolve=>socket.once("data",b=>resolve(b.toString())))
                            await socket.write(Buffer.from("stream\n"))
                            const echoed=await reply
                            await socket.close()
                            const output=(await device.shell("fixture")).toString()
                            let denied=false
                            try{await device.shell("other")}catch{denied=true}
                            console.log(JSON.stringify([device.model(),device.serial(),value,dark,info.text,echoed,output,denied]))
                        }finally{await device.close()}
                    })().catch(e=>{console.error(e);process.exitCode=1})
                """
                results=[]
                class Guest(BaseHTTPRequestHandler):
                    def log_message(self,*args):
                        pass
                    def do_POST(self):
                        url=self.rfile.read(int(self.headers["Content-Length"])).decode()
                        try:
                            result=subprocess.run(["node","-e",peer,url],capture_output=True,text=True,timeout=20)
                            results.append((result.returncode,result.stdout,result.stderr))
                        except Exception as e:
                            results.append((1,"",str(e)))
                        self.send_response(200)
                        self.end_headers()
                with ThreadingHTTPServer(("127.0.0.1",0),Guest) as guest:
                    threading.Thread(target=guest.serve_forever,daemon=True).start()
                    try:
                        closed=cli(r"""
                            const server=await _android.launchServer({deviceSerialNumber:"fixture"})
                            try{
                                const api=await request.newContext()
                                await api.post(args.origin,{data:server.wsEndpoint()})
                                await api.dispose()
                            }finally{await server.close()}
                            return server.isClosed()
                        ""","--args="+json.dumps({"origin":"http://127.0.0.1:"+str(guest.server_port)}),entry="run")["result"]
                        assert closed and results and results[0][0]==0,results
                        assert json.loads(results[0][1])==["Mobile test","fixture","42",True,"Peer","stream\n","fixture\n",True],results
                        assert not failed,failed
                        print("Official Android client against CyberHand passed.")
                    finally:
                        guest.shutdown()
                # An official Android server talks to the fixture only.
                # It may discover a WebView but must never receive a UI
                # request or an unapproved package restart.
                listener=r"""
                    const {_android}=require(process.env.CH_TEST_PLAYWRIGHT_CORE)
                    ;(async()=>{
                        const server=await _android.launchServer({
                            host:"127.0.0.1",adbHost:"127.0.0.1",adbPort:Number(process.argv[1]),
                            deviceSerialNumber:"fixture",omitDriverInstall:true
                        })
                        console.log(server.wsEndpoint())
                        process.stdin.resume()
                        process.stdin.once("end",async()=>await server.close())
                    })().catch(e=>{console.error(e);process.exitCode=1})
                """
                with subprocess.Popen(["node","-e",listener,str(adb.server_address[1])],
                        stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True) as peer_server:
                    try:
                        url=peer_server.stdout.readline().strip()
                        assert url.startswith("ws://127.0.0.1:"),url
                        grants={k:v for k,v in preset.items() if k not in ("port","ui")}
                        remote={"wsEndpoint":url,"device":grants,"wsHeaders":{"X-Fixture":"ok"}}
                        presets={"peer":{"androidConnect":remote},
                            "other":{"androidConnect":dict(remote,device=dict(grants,serial="other"))}}
                        (root/"home"/"browser.jsonc").write_text(json.dumps({"presets":presets}),encoding="utf8")
                        data=cli("--browser-root=mobile",r"""
                            const denied=[]
                            for(const opts of [{preset:"other"},{preset:"peer",headers:{"X-Fixture":"bad"}}]){
                                try{await _android.connect(args.url,{...opts,timeout:3000})}catch(error){denied.push(error.message)}
                            }
                            const d=await _android.connect(args.url,{preset:"peer",timeout:5000})
                            try{
                                for(const op of [()=>d.shell("other"),()=>d.tap({res:"name"}),()=>d.launchBrowser()]){
                                    try{await op()}catch(error){denied.push(error.message)}
                                }
                                const v=await d.webView({pkg:"example.app"},{timeout:2000})
                                const page=await v.page()
                                await page.setContent('<button onclick="this.innerText=99">Click</button>')
                                await page.getByRole("button").click()
                                const text=await page.locator("button").textContent()
                                await page.context().close()
                                const socket=await d.open("shell:echo")
                                await socket.write(new TextEncoder().encode("hello\n"))
                                const echoed=await new Promise(resolve=>socket.once("data",b=>resolve(b.toString())))
                                await socket.close()
                                const image=await d.screenshot()
                                const result=await d.shell("fixture")
                                return [d.serial(),d.model(),v.pid(),text,echoed,image.length,result.toString(),denied]
                            }finally{await d.close()}
                        ""","--args="+json.dumps({"url":url}),entry="run")["result"]
                        assert data[:7]==["fixture","Mobile test",425,"99","hello\n",8,"fixture\n"] and len(data[-1])==5,data
                        assert not failed,failed
                        print("CyberHand Android client against official Android server passed.")
                    finally:
                        peer_server.stdin.close()
                        assert peer_server.wait(timeout=8)==0,peer_server.stderr.read()
            print("Android grants, device lease, binary transfers, browser launch and WebView page passed.")
        finally:
            adb.shutdown()
            cli("-s","phone","close")


def check_cdp(cli, root, origin):
    """Use only the private test browser's published debugger endpoint."""
    (root/"home").mkdir(exist_ok=True)
    source=cli("-s","source","open","/first","--config=browser.json","--profile=cdp-source")
    directory=root/"cdp-source"
    port,path=(directory/"DevToolsActivePort").read_text().splitlines()[:2]
    address="http://127.0.0.1:"+port
    endpoint="ws://127.0.0.1:"+port+path
    (root/"home"/"browser.jsonc").write_text(json.dumps({"presets":{
        "local":{"viewport":{"width":521,"height":309},"cdpEndpoint":address,"cdpHeaders":{"X-Test":"local"}},
        "ws":{"browser":{"cdpEndpoint":endpoint}},
        "profile":{"userDataDir":str(directory),"cdpEndpoint":"remote-debugging://chromium"}
    }}),encoding="utf8")
    try:
        r=cli("run-code",r"""async (p,address)=>{
            const rows=[]
            for (const preset of ["local","ws","profile"]){
                const options={preset,noDefaults:true,timeout:8500}
                const attached=preset==="local"?await chromium.connectOverCDP(address,options):await chromium.connectOverCDP(options)
                const contexts=attached.contexts()
                const pages=contexts[0].pages()
                const title=await pages[0].title()
                const start=await pages[0].evaluate(()=>window.count||0)
                await pages[0].evaluate(()=>window.count=(window.count||0)+1)
                if(preset==="local"){
                    const extra=await contexts[0].newPage()
                    const width=await extra.evaluate(()=>innerWidth)
                    if(width===521)throw new Error("noDefaults applied preset geometry")
                    await extra.close()
                }
                const state=[attached.browserType().name(),contexts.length,pages.length,title,start,attached.isConnected()]
                await attached.close()
                rows.push([...state,attached.isConnected(),contexts[0].isClosed()])
            }
            const denials=[]
            for (const op of [
                ()=>chromium.connectOverCDP("http://127.0.0.1:1",{preset:"local"}),
                ()=>chromium.connectOverCDP(address),
                ()=>chromium.connectOverCDP({preset:"local",headers:{"x-test":"changed"}}),
                ()=>firefox.connectOverCDP(address),
                ()=>chromium.connectOverCDP("extension://chrome?userDataDir=x"),
                ()=>chromium.connectOverCDP("extension://chrome/Other")
            ]){try{await op()}catch(e){denials.push(e.message)}}
            return [rows,denials]
        }""","--arg="+json.dumps(address))["result"]
        rows,denials=r
        assert rows==[["chromium",1,1,"Local only",i,True,False,True] for i in range(3)],rows
        assert len(denials)==6 and all(key in message for key,message in zip(
            ["cdpEndpoint","cdpEndpoint","configured CDP header","Chromium","host preset","host preset"],denials)),denials
        assert cli("-s","source","eval","window.count")["result"]==3
        # A custom transport has no filesystem or socket grant. The
        # handshake must yield to its own callbacks before a page exists.
        custom=cli("run-code",r"""async ()=>{
            let opened=0,closed=0
            const stream={
                open(){opened++},
                send({id,method}){
                    const result=method==="Browser.getVersion"?{product:"Fixture/1"}:
                        method==="Target.getBrowserContexts"?{defaultBrowserContextId:"fixture"}:{}
                    this.onmessage({id,result})
                },
                close(){closed++}
            }
            const attached=await chromium.connectOverCDP(stream,{timeout:2500})
            const version=attached.version()
            await attached.close()
            return [opened,version,closed]
        }""")["result"]
        assert custom==[1,"1",1],custom
        check_cdp_files(cli,root)
        check_cdp_downloads(cli,root,origin)
        # A performance trace can include all renderers, even with an
        # explicit page argument. Never expose another controller's data.
        isolation=cli("-s","source","run-code",r"""async p=>{
            const other=await chromium.connectOverCDP({preset:"local",noDefaults:true})
            const errors=[]
            const denied=async fn=>{try{await fn()}catch(e){errors.push(e.message)}}
            try{
                await denied(()=>other.startTracing())
                await browser.startTracing(p,{categories:["-*","blink.user_timing"]})
                const foreign=await other.newContext()
                await foreign.newPage()
                await denied(()=>browser.stopTracing())
                await denied(()=>browser.startTracing())
                await foreign.close()
            }finally{await other.close()}
            return errors
        }""")["result"]
        assert len(isolation)==3 and all(key in message for key,message in zip(
            ["launched by","discarded","private context"],isolation)),isolation
        rejected=cli("-s","invalid","attach","--preset=local","--cdp="+endpoint,fail=True)
        assert "cdpEndpoint" in rejected["error"],rejected
        # Each controller can see the shared profile and only its own
        # private targets, both at connection time and after new pages open.
        private=cli("-s","source","tab-new","/owner","--isolated-context=qa")["tab"]
        result=cli("-s","other","attach","--cdp="+address,'--headers={"X-Test":"local"}')
        assert result["browserId"]!=source["browserId"] and result["attached"]
        assert cli("-s","other","title")["result"]=="Local only"
        assert len(result["result"]["tabs"])==1,result
        def other(*args,**kwargs):
            return cli("-s","other",*args,owner="second",**kwargs)
        try:
            other("attach","--preset=local","--no-defaults","--slow-mo=110.5")
            before=time.monotonic()
            other("mousemove","45","50")
            assert time.monotonic()-before>=0.105
            mine=other("tab-new",origin+"/second","--isolated-context=qa")["tab"]
            other("eval",'document.title="Controller two";0')
            assert other("title")["result"]=="Controller two"
            assert len(other("tab-list")["result"]["tabs"])==2
            assert len(cli("-s","source","tab-list")["result"]["tabs"])==2
            assert len(cli("-s","other","tab-list")["result"]["tabs"])==1
            other("title","--tab="+private,fail=True)
            cli("-s","source","title","--tab="+mine,fail=True)
            cli("-s","other","tab-new",origin+"/third","--isolated-context=qa")
            assert len(other("tab-list")["result"]["tabs"])==2
            # Initial Target events and protocol enumeration have to use
            # the same ownership boundary as the ordinary tab list.
            inspection=other("run-code",r"""async p=>{
                const session=await browser.newBrowserCDPSession()
                const urls=[]
                session.on("Target.targetCreated",({targetInfo})=>{
                    if(targetInfo.type==="page")urls.push(targetInfo.url)
                })
                await session.send("Target.setDiscoverTargets",{discover:true})
                const {targetInfos}=await session.send("Target.getTargets")
                const {browserContextIds}=await session.send("Target.getBrowserContexts")
                await session.detach()
                return [urls.sort(),targetInfos.filter(t=>t.type==="page").map(t=>t.url).sort(),browserContextIds.length]
            }""")["result"]
            visible=[origin+"/first",origin+"/second"]
            assert inspection==[visible,visible,1],inspection
            other("context-close","qa")
            assert len(cli("-s","other","tab-list")["result"]["tabs"])==2
        finally:
            cli("close-all",owner="second")
        cli("-s","other","detach")
        assert cli("-s","source","title")["result"]=="Local only"
    finally:
        cli("-s","source","close")
    print("CDP discovery, profile, detach, preset restrictions and concurrent controller contexts passed.")


def check_channel_tracing(peer,root):
    """Never transfer another client's timeline, even after it disconnects."""
    root.mkdir()
    def scoped(*args,**kw):
        return peer(*[arg.replace("--browser-root=","--browser-root="+root.name+"/") for arg in args],**kw)
    check_chromium_tracing(scoped,root)
    errors=peer("run-code",r"""async p=>{
        const errors=[]
        async function denied(fn){try{await fn()}catch(e){errors.push(e.message)}}
        await browser.startTracing(p,{categories:["-*","blink.user_timing"]})
        const other=await chromium.connect({preset:"remote"})
        try{
            const ctx=await other.newContext()
            const tab=await ctx.newPage()
            await tab.evaluate(()=>performance.mark("private"))
            await denied(()=>browser.stopTracing())
            await denied(()=>browser.startTracing())
        }finally{await other.close()}
        return errors
    }""")["result"]
    assert len(errors)==2 and all("another controller" in error for error in errors),errors


def check_channel_cdp(cli,peer,engine,origin):
    """A shared endpoint can also be an unfiltered Playwright server."""
    if engine!="chromium":
        peer("run-code","async p=>browser.newBrowserCDPSession()",fail=True)
        peer("run-code","async p=>p.context().newCDPSession(p)",fail=True)
        return
    def other(*args):
        return cli("-s","cdp-peer",*args,owner="other")
    other("connect","--preset=remote")
    try:
        other("context-new","same")
        other("tab-new",origin+"/private-cdp-page","--isolated-context=same")
        def targets(client):
            return client("run-code",r"""async p=>{
                const c=await browser.newBrowserCDPSession()
                const seen=[]
                c.on("Target.targetCreated",e=>seen.push(e.targetInfo))
                await c.send("Target.setDiscoverTargets",{discover:true})
                const {targetInfos}=await c.send("Target.getTargets")
                const {browserContextIds}=await c.send("Target.getBrowserContexts")
                const session=await p.context().newCDPSession(p)
                const {targetInfo}=await session.send("Target.getTargetInfo")
                let denied=false
                try{await session.send("Target.getTargetInfo",{targetId:targetInfo.targetId})}
                catch(e){denied=e.message.includes("Unsupported CDP")}
                return [denied,browserContextIds, targetInfo.browserContextId,
                    [seen,targetInfos].map(items=>items.filter(i=>i.type==="page").map(i=>i.url))]
            }""")["result"]
        left,right=targets(peer),targets(other)
        assert left[2]!=right[2],(left,right)
        for info,client in [(left,peer),(right,other)]:
            denied,ids,current,observations=info
            url=client("url")["result"]
            assert denied and ids==[current] and observations==[[url],[url]],info
    finally:
        other("close")
    check_cdp_sessions(peer,origin)
    print("Playwright CDP responses and discovery events stayed on the correct connection.")


def check_channel_coverage(peer,engine):
    """A script cannot stop a persistent collector or strand its own."""
    if engine!="chromium":
        for kind in ("js","css"):
            assert "Chromium" in peer("coverage-start",kind,fail=True)["error"]
        return
    peer("coverage-start","js")
    peer("run-code","async p=>p.coverage.stopJSCoverage()",fail=True)
    peer("coverage-start","js",fail=True)
    peer("eval",r'eval("window.cliSample=1\n//# sourceURL=cli.js")')
    scripts=peer("coverage-stop","js")["result"]
    assert any(s["url"]=="cli.js" for s in scripts)
    report=peer("run-code",r"""async page=>{
        const coverage=page.coverage
        await coverage.startJSCoverage({resetOnNavigation:false,reportAnonymousScripts:true})
        await coverage.startCSSCoverage()
        await page.evaluate(()=>{
            const style=document.createElement("style")
            style.textContent="body{margin:7px} .absent{margin:9px} /*# sourceURL=sample.css */"
            document.head.append(style)
            document.body.offsetHeight
            eval("function visited(x){if(x)return 9;return 0} visited(1)\n//# sourceURL=sample.js")
            eval("function anonymousSample(){return 8} anonymousSample()")
        })
        const scripts=await coverage.stopJSCoverage()
        await page.evaluate(()=>{document.body.className="later"})
        const styles=await coverage.stopCSSCoverage()
        const sample=scripts.find(r=>r.url==="sample.js")
        const fn=sample?.functions.find(f=>f.functionName==="visited")
        const css=styles.find(r=>r.url==="sample.css")
        return [!!sample?.scriptId,!!sample?.source?.includes("visited(1)"),fn?.isBlockCoverage,
                fn?.ranges.map(r=>r.count),scripts.some(s=>!s.url && s.source?.includes("function anonymousSample()")),
                css?.ranges.map(r=>css.text.slice(r.start,r.end))]
    }""")["result"]
    assert report==[True,True,True,[1,0],True,["body{margin:7px}"]],report
    peer("run-code",r"""async p=>{await p.coverage.startJSCoverage();await p.coverage.startCSSCoverage()}""")
    for kind in ("js","css"):
        peer("coverage-start",kind)
        peer("coverage-stop",kind)
    print("Playwright coverage counts, CSS ranges and run isolation passed.")


def check_independent_requests(cli, official):
    """The remote factory never silently substitutes the local HTTP client."""
    result=cli("run-code",r"""async p=>{
        const base=new URL(p.url()).origin
        const local=await request.newContext({baseURL:base})
        const self=await local.get("/headers")
        if(self.status()!==200)throw Error("local request failed")
        await local.dispose()
        const original=await p.context().cookies()
        let remote
        try{remote=await browser.request.newContext({baseURL:base,extraHTTPHeaders:{"X-Name":"remote"},maxRedirects:4})}
        catch(e){return {reason:e.message}}
        const x=await (await remote.get("/headers")).json()
        const login=await remote.get("/api-login")
        const cookies=await remote.cookies()
        const isolated=await p.context().cookies()
        await remote.addCookies([{url:base+"/",name:"data",value:"A"}])
        const saved=await remote.storageState()
        await remote.clearCookies({name:/other|data/})
        const remain=await remote.cookies(base)
        const second=await browser.request.newContext({baseURL:base,storageState:saved})
        const next=await second.cookies()
        await second.dispose()
        const response=await remote.get("/redirect")
        const code=response.status()
        const logs=await response.fetchLog()
        await remote.dispose()
        return [x["X-Name"]??x["x-name"],cookies.length,isolated.length-original.length,saved.cookies.length,remain.length,next.length,code,logs.length,
          await response.text().then(()=>false,()=>true)]
    }""")["result"]
    if official:
        assert "not allowed" in result["reason"],result
    else:
        assert result==["remote",2,0,3,1,3,200,4,True],result
    print("Independent API context ownership and endpoint policy passed.")


def check_channel_requests(cli):
    """Cookies live at the browser endpoint. Bodies belong to this run."""
    result=cli("run-code","""async p=>{
        p.setDefaultTimeout(6000)
        const base=new URL(p.url()).origin
        const c=p.context(), api=c.request, out=[]
        const res=await p.request.get(base+"/api-login")
        out.push([res.status(),await res.text(),res.headersArray().filter(h=>h.name.toLowerCase()==="set-cookie").length])
        await res.dispose()
        out.push(await res.body().then(()=>false,()=>true))
        out.push(await p.evaluate(()=>document.cookie))
        await p.evaluate(()=>{document.cookie="fromPage=three; Path=/"})
        const redirect=await api.get(base+"/redirect",{headers:{"X-Note":"private"}})
        const headers=await redirect.json()
        const log=await redirect.fetchLog()
        if(JSON.stringify(log)!==JSON.stringify(["→ GET "+base,"← 302 Found","→ GET "+base,"← 200 OK"]))
            throw Error("Unexpected redirect diagnostics "+JSON.stringify(log))
        await redirect.dispose()
        if(!await redirect._fetchLog().then(()=>false,()=>true))throw Error("Log survived disposal")
        out.push((headers.Cookie??headers.cookie).split(";").map(s=>s.trim()).sort())
        const blank=await browser.newContext({baseURL:base})
        const isolated=await (await blank.request.get("/headers")).json()
        out.push(!isolated.Cookie && !isolated.cookie)
        await blank.close()
        out.push(await (await api.get(base+"/compressed")).text())
        out.push((await api.get(base+"/redirect",{maxRedirects:0})).status())
        out.push(await api.get(base+"/invalid",{failOnStatusCode:true}).then(()=>false,()=>true))
        out.push(await api.get(base+"/api-slow",{timeout:35}).then(()=>false,()=>true))
        out.push(await (await api.post(base+"/echo",{data:{count:2}})).json())
        out.push(await (await api.post(base+"/echo",{form:{word:"a+b"}})).text())
        const multi=await (await api.post(base+"/echo",{multipart:{a:"yes",file:{
            name:"sample.txt",mimeType:"text/plain",buffer:new Uint8Array([97,98])}}})).text()
        out.push(multi.includes('filename="sample.txt"')&&multi.includes("ab"))
        await p.route("**/echo",async r=>{
            const original=await r.fetch()
            await r.fulfill({response:original,status:209})
            await original.dispose()
        })
        out.push(await p.evaluate(async()=>{
            const res=await fetch("/echo",{method:"POST",body:new Uint8Array([0,253,129,65])})
            return [res.status,res.headers.get("X-Reply"),Array.from(new Uint8Array(await res.arrayBuffer()))]
        }))
        await c.clearCookies()
        return out
    }""")["result"]
    assert result==[[200,"ok",2],True,"other=two",["fromPage=three","other=two","secret=one"],
        True,"decoded",302,True,True,{"count":2},"word=a%2Bb",True,[209,"accepted",[0,253,129,65]]],result
    print("Connected API cookie isolation, HTTP bodies, redirect, timeout and route.fetch passed.")
    check_channel_headers(cli)
    check_channel_debugger(cli)


def check_channel_debugger(peer):
    """A stop yields to nested page reads and preserves the original call site."""
    code=r"""async (page,line)=>{
        page.setDefaultTimeout(5000)
        const dbg=page.context().debugger
        const button=page.locator("button")
        await page.setContent('<button onclick="this.textContent=Number(this.textContent)+1">0</button>')
        const calls=[],rows=[]
        const wait=()=>dbg.waitForEvent("pausedstatechanged",{timeout:3500})
        const stop=async fn=>{
            const changed=wait(), pending=fn()
            await changed
            const details=dbg.pausedDetails()
            rows.push([details.title,details.location,await button.textContent()])
            return {pending}
        }
        await dbg.requestPause()
        const first=await stop(()=>button.click())
        dbg.on("apicallsupdated",items=>{for(const item of items)calls.push([item.title,item.status,item.location,item.actionPoint])})
        await dbg._enable()
        await Promise.all([wait(),dbg.next(),first.pending])
        const second=await stop(()=>button.click())
        await dbg.runTo({file:"run.js",line})
        await second.pending
        await page.content()
        const third=await stop(()=>button.click())
        await Promise.all([wait(),dbg.resume(),third.pending])
        const last=await stop(()=>page.pause())
        await dbg.resume()
        await last.pending
        return [rows,await button.textContent(),calls]
    }"""
    line=next(i for i,s in enumerate(code.splitlines(),1) if "const third=" in s)
    r=peer("run-code",code,"--arg="+str(line))["result"]
    assert r[0][2][1]["line"]==line and all(t[1]["file"]=="run.js" for t in r[0]),r[0]
    assert any(t[3] for t in r[2] if t[0].startswith("Click")),r[2]
    assert r[1]=="3" and [t[2] for t in r[0]]==["0","1","2","3"]
    # Unconsumed steps cannot follow a connection into another script.
    peer("run-code","async p=>{await p.context().debugger.requestPause()}")
    assert peer("run-code","async p=>{p.setDefaultTimeout(2000);await p.click('button');return await p.textContent('button')}")["result"]=="4"
    peer("goto","/first")
    print("Peer debugger pause, step, run to line, input point and run cleanup passed.")


def check_channel_headers(cli):
    """The navigation response must work even without event subscriptions."""
    result=cli("run-code",r"""async page=>{
        const base=new URL(page.url()).origin
        const response=await page.goto(base+"/redirect")
        const req=response.request(), prev=req.redirectedFrom(), sizes=await req.sizes()
        const next=await page.goto(base+"/api-login")
        const lines=(await next.headersArray()).filter(r=>r.name.toLowerCase()==="set-cookie")
        const out=[prev.url().endsWith("/redirect"),prev.redirectedTo()===req,(await prev.response()).status(),
            (await response.httpVersion()).toUpperCase().startsWith("HTTP/"),
            sizes.requestHeadersSize>0,sizes.responseHeadersSize>0,sizes.requestBodySize,sizes.responseBodySize>0,
            !!(await req.allHeaders()).host,await response.headerValue("CONtent-type"),
            lines.length,(await next.headerValues("SET-cookie")).length,(await next.allHeaders())["set-cookie"].split("\n").length,
            await next.text()]
        await page.context().clearCookies()
        await page.goto(base+"/first")
        return out
    }""")["result"]
    assert result==[True,True,302,True,True,True,0,True,True,"application/json",2,2,2,"ok"],result
    rows=cli("requests","--all","--static")["result"]
    i=str(next(r["index"] for r in reversed(rows) if r["url"].endswith("/api-login")))
    headers=cli("response-headers",i)["result"]
    assert len(next(v for k,v in headers.items() if k.lower()=="set-cookie").splitlines())==2
    print("Channel raw headers, duplicate values, redirect identity and transfer sizes passed.")


def check_channel_routes(cli):
    """Serve real navigations, fallback edits and simultaneous fetches."""
    before=len(Page.visits)
    posts=len(Page.posts)
    result=cli("run-code","""async p=>{
        p.setDefaultTimeout(6000)
        const c=p.context(), out=[], calls=[]
        const base=new URL(p.url()).origin
        const doc=title=>({contentType:"text/html",body:"<title>"+title+"</title>"})
        const wide=async (r,req)=>{
            calls.push([req.isNavigationRequest(),r.request()===req])
            await r.fulfill(doc("Context"))
        }
        await c.route("**/ch-doc",wide,{times:2})
        await p.route("**/ch-doc",r=>r.fallback())
        await p.route(/ch-doc$/,r=>r.fulfill(doc("Page")),{times:1})
        const go=async page=>{
            const response=await page.goto(base+"/ch-doc")
            out.push([response.status(),await page.title()])
        }
        await go(p)
        await go(p)
        const other=await c.newPage()
        await go(other)
        await go(other)
        await other.close()
        await p.bringToFront()
        await c.unroute("**/ch-doc",wide)
        await p.route("**/ch-rewrite",async(r,req)=>{
            out.push([req.method(),req.headers()["x-run"],req.url().endsWith("/echo"),Array.from(req.postDataBuffer())])
            await r.continue()
        })
        await p.route("**/ch-rewrite",r=>r.fallback({url:base+"/echo",method:"PUT",
            postData:new Uint8Array([255,0,7,6,5]),headers:{"X-Run":"remote"}}))
        out.push(await p.evaluate(async()=>{
            const r=await fetch("/ch-rewrite",{method:"POST",body:"abc"})
            return [r.status,Array.from(new Uint8Array(await r.arrayBuffer()))]
        }))
        await p.route("**/ch-stop",r=>r.abort("connectionrefused"))
        await p.route("**/ch-bin",r=>r.fulfill({body:new Uint8Array([1,0,255])}))
        await p.route("**/ch-json/*",async(r,req)=>{
            let invalid=false
            try{await r.fulfill({status:900})}catch{invalid=true}
            await r.fulfill({status:202,json:{n:req.url().split("/").pop(),invalid}})
        })
        out.push(await p.evaluate(()=>Promise.all([
            fetch("/ch-stop").then(()=>false,()=>true),
            fetch("/ch-bin").then(r=>r.arrayBuffer()).then(buf=>Array.from(new Uint8Array(buf))),
            ...[1,2,3].map(n=>fetch("/ch-json/"+n).then(async r=>[r.status,await r.json()]))
        ])))
        await p.unrouteAll()
        await p.goto(base+"/first")
        return [calls,out]
    }""")["result"]
    body=[255,0,7,6,5]
    assert result==[[[True,True]]*2,[[200,"Page"],[200,"Context"],[200,"Context"],[200,"Local only"],
        ["PUT","remote",True,body],[201,body],[True,[1,0,255],
        *[[202,{"n":str(i),"invalid":True}] for i in (1,2,3)]]]],result
    assert [p for p in Page.visits[before:] if p.startswith("/ch-")]==["/ch-doc"],Page.visits[before:]
    assert Page.posts[posts:]==["/echo"],Page.posts[posts:]
    print("Connected navigation routes, context limits, fallback edits, concurrency and raw bytes passed.")


def check_channel_callbacks(cli):
    """A parked operation can call into another page operation and resume once."""
    result=cli("run-code","""async p=>{
        const c=p.context(), result=[]
        p.setDefaultTimeout(6000)
        const f=await c.exposeBinding("joinTitle",async ({page,context,frame},a,b)=>{
            if(a==="fail")throw Error("binding refused")
            return [page===p,context===c,frame===p.mainFrame(),a.self===a,b.self===b,await p.title(),String(b.x)]
        })
        const g=await p.exposeFunction("twice",x=>2*x)
        result.push(await p.evaluate(async()=>{
            const a={},b={x:23n};a.self=a;b.self=b
            window.count=(window.count||0)+1
            const value=await joinTitle(a,b)
            return [value,await twice(8),await joinTitle("fail").catch(e=>e.message),window.count]
        }))
        result.push(await p.evaluate(()=>Promise.all([twice(2),twice(7),twice(11)])))
        await f.dispose()
        await g.dispose()
        const add=n=>n+10
        result.push(await p.evaluate(fn=>fn(2),add,{exposeFunctions:true}))
        const init=await c.addInitScript(x=>{window.test=x.fn;window.message=String(x.n)},
            {fn:add,n:7n},{exposeFunctions:true})
        await p.reload()
        result.push(await p.evaluate(async()=>[await window.test(4),window.message,typeof window.joinTitle]))
        await init.dispose()
        await p.reload()
        result.push(await p.evaluate(()=>typeof window.test))
        return result
    }""")["result"]
    assert result==[[[True,True,True,True,True,"Local only","23"],16,"binding refused",1],
                    [4,14,22],12,[14,"7","undefined"],"undefined"],result
    print("Connected browser callbacks, nested actions, graphs and initialization passed.")


def check_channel_casts(guest, folder):
    """The peer may queue frames before the first reply and during a callback."""
    guest("run-code",r"""async page=>{
        await page.screencast.start({onFrame:()=>{}})
        throw new Error("interrupt cast")
    }""",fail=True)
    guest("video-stop",fail=True)
    earliest=time.time()*1000-1000
    frames,maximum,movie,again,viewport=guest("run-code",r"""async page=>{
        const frames=[], cast=page.screencast
        const viewport=await page.evaluate(()=>[innerWidth,innerHeight])
        let active=0,max=0
        await page.evaluate(()=>document.body.style.background="white")
        const note=await cast.showOverlay("<div>Sample</div>")
        await cast.hideOverlays()
        await cast.showOverlays()
        await note.dispose()
        await cast.showChapter("Demo",{duration:100})
        const style=await cast.showActions({position:"bottom",fontSize:16,cursor:"none"})
        await cast.start({size:{width:320,height:180},fps:15,path:"live.webm",onFrame:async f=>{
            max=Math.max(max,++active)
            await page.title()
            frames.push([f.data[0],f.data[1],f.timestamp,f.viewportWidth,f.viewportHeight])
            await page.waitForTimeout(75)
            --active
        }})
        await page.waitForTimeout(180)
        for(const color of ["blue","green","red","yellow","purple"]){
            await page.evaluate(color=>document.body.style.background=color,color)
            await page.waitForTimeout(160)
        }
        const movie=await cast.stop()
        await style.dispose()
        let next=0
        const later=await cast.start({onFrame:async()=>{
            ++next
            await cast.stop()
        }})
        await page.evaluate(()=>document.body.style.background="blue")
        await page.waitForTimeout(380)
        await later.dispose()
        return [frames,max,movie,next,viewport]
    }""","--browser-root=.","--timeout=35000")["result"]
    latest=time.time()*1000+1000
    assert len(frames)>=2 and maximum==1 and again==1,(frames,maximum,again)
    assert all(f[:2]==[255,216] and f[3:]==viewport and earliest<=f[2]<=latest for f in frames),frames
    assert movie["frames"]>=2 and movie["bytes"]==(folder/"live.webm").stat().st_size,movie
    assert (folder/"live.webm").read_bytes()[:4]==bytes.fromhex("1a45dfa3")
    # A script chooses neither the stop target nor the destination of
    # a recording started by a separate host command on the same page.
    guest("video-start","manual.mp4","--size=320x180","--fps=15")
    denied=guest("run-code",r"""async page=>{
        let denied=false
        try{await page.screencast.stop()}catch(e){denied=e.message.includes("owned")}
        await page.evaluate(()=>document.body.style.background="red")
        await page.waitForTimeout(290)
        await page.evaluate(()=>document.body.style.background="blue")
        await page.waitForTimeout(550)
        return denied
    }""")["result"]
    result=guest("video-stop")["result"]
    data=(folder/"manual.mp4").read_bytes()
    assert denied and data[4:8]==b"ftyp" and result["bytes"]==len(data),result
    assert result["frames"]>=2 and result["fps"]==15 and result["duration"]>=400,result
    assert 0<result["width"]<=320 and 0<result["height"]<=180,result
    print("Remote screencast callbacks, nested stop, overlays and video export passed.")


def check_channel_movies(guest, folder, tab):
    """A save must not occupy the slot needed to close its recording page."""
    result=guest("run-code",r"""async page=>{
        const c=await browser.newContext({recordVideo:{dir:"copies",size:{width:256,height:144},fps:15}})
        const p=await c.newPage("/first")
        const v=p.video()
        let remote=false
        try { await v.path() } catch(error){remote=error.message.includes("saveAs")}
        const early=v.saveAs("early.webm")
        await p.evaluate(()=>document.body.style.background="red")
        await p.waitForTimeout(250)
        await p.evaluate(()=>document.body.style.background="blue")
        await p.waitForTimeout(150)
        const q=await c.newPage("/other")
        const other=q.video()
        await q.evaluate(()=>document.body.style.background="green")
        await q.waitForTimeout(140)
        await p.close()
        const a=await early
        await c.close()
        const b=await v.saveAs("late.webm")
        const d=await other.saveAs("other.webm")
        await v.delete()
        await other.delete()
        return [remote,a,b,d]
    }""","--browser-root=.","--timeout=40000")["result"]
    first=(folder/"early.webm").read_bytes()
    second=(folder/"other.webm").read_bytes()
    assert first==(folder/"late.webm").read_bytes() and first!=second
    assert result[1]["frames"]>=2,result[1]
    assert first[:4]==second[:4]==bytes.fromhex("1a45dfa3")
    assert {v.read_bytes() for v in (folder/"copies").glob("*.webm")}=={first,second}
    assert result[0] and all(r["width"]==256 and r["height"]==144 and r["frames"]>0 for r in result[1:]),result
    guest("tab-select",tab)
    print("Remote video streaming, early saves, independent files and deletion passed.")


def check_webmcp(cli, engine):
    """A saved registration never resolves another document's same-name tool."""
    if engine=="webkit":
        assert "WebKit" in cli("webmcp-list",fail=True)["error"]
        return
    code=r"""async page=>{
        await page.evaluate(()=>{
            const f=document.createElement("iframe")
            f.name="sub"
            f.srcdoc="<button>Inner</button>"
            document.body.appendChild(f)
        })
        await page.frameLocator("iframe[name=sub]").locator("button").waitFor({timeout:7000})
        const child=page.frame("sub")
        const events=[]
        page.webmcp.on('toolsupdated',()=>events.push("main"))
        child.webmcp.on('toolsupdated',()=>events.push("sub"))
        const register=word=>{
            const ctx=document.modelContext??navigator.modelContext
            ctx.registerTool({name:"fixture",description:"Local "+word,annotations:{readOnlyHint:true,untrustedContentHint:true},
                inputSchema:{type:"object",properties:{value:{type:"string"}}},
                execute:async ({value})=>({content:[{type:"text",text:word+"/"+value}]})})
        }
        await page.evaluate(register,"main")
        if(CHROMIUM)await child.evaluate(register,"sub")
        const list=await page.webmcp.tools()
        const inner=await child.webmcp.tools()
        const outer=await page.webmcp.callTool("fixture",{value:"hi"})
        const ret=await child.webmcp.callTool("fixture",{value:"hi"}).catch(e=>e.message)
        return [page.webmcp===page.mainFrame().webmcp,events,list,inner,outer,ret]
    }"""
    result=cli("run-code",code.replace("CHROMIUM",json.dumps(engine=="chromium")))["result"]
    main,events,outer,inner,first,second=result
    assert main and len(outer)==1 and outer[0]["description"]=="Local main",result
    assert outer[0]["annotations"]["readOnly"] and first["content"][0]["text"]=="main/hi",result
    assert "frameId" not in outer[0] and "toolId" not in outer[0]
    if engine=="chromium":
        assert events==["main","sub"] and len(inner)==1 and inner[0]["description"]=="Local sub",result
        assert second["content"][0]["text"]=="sub/hi",result
        assert "multiple frames" in cli("webmcp-call","fixture",fail=True)["error"]
    else:
        assert not inner and "No WebMCP tool" in second,result
    rows=cli("webmcp-list")["result"]["tools"]
    assert len(rows)==(2 if engine=="chromium" else 1),rows
    for item in rows:
        reply=cli("webmcp-call","fixture","--frame="+item["frameId"],"--tool-id="+item["toolId"],
                  '--params={"value":"ok"}')["result"]
        assert reply["untrusted"] and reply["output"]["content"][0]["text"]==item["description"][6:]+"/ok",reply
    item=next(t for t in rows if t["description"]=="Local main")
    cli("goto","/first")
    assert cli("webmcp-list")["result"]["tools"]==[]
    cli("eval",r"""(document.modelContext??navigator.modelContext).registerTool({name:"fixture",
        description:"Replacement",execute:async()=>({content:[{type:"text",text:"new"}]})})""")
    cli("webmcp-call","fixture","--tool-id="+item["toolId"],fail=True)
    cli("goto","/first")
    # A caller can abandon a tool that never replies without losing
    # live handles from another operation in the same run.
    row=cli("run-code",r"""async page=>{
        const reg=await page.evaluate(()=>{
            const ctx=document.modelContext??navigator.modelContext
            ctx.registerTool({name:'pending',description:'Never answers',inputSchema:{type:"object"},execute:()=>new Promise(()=>{})})
            return true
        })
        const keep=await page.evaluateHandle(()=>({marker:37}))
        const cancel=new AbortController()
        const active=page.webmcp.callTool("pending",{}, {timeout:4500,signal:cancel.signal}).then(()=>false,e=>e.name)
        await page.waitForTimeout(100)
        cancel.abort()
        const result=await active
        let timeout=false
        try{await page.webmcp.callTool("pending",{}, {timeout:190})}catch(e){timeout=/time/i.test(e.message)||String(e)}
        return [reg,result,timeout,await keep.evaluate(o=>o.marker)]
    }""")["result"]
    assert row==[True,"AbortError",True,37],row
    cli("goto","/first")
    print("WebMCP scope, updates, revocation, timeout and cancellation passed.")


def check_channel_locators(peer):
    """The wire parent may be the querying frame, not the DOM owner."""
    row=peer("run-code",r"""async page=>{
        const p=await page.context().newPage()
        try{
            p.setDefaultTimeout(11000)
            await p.setContent('<button data-testid="go" onclick="window.taps++">Select</button>'+
                '<input data-qa="note"><iframe name="child" data-qa="sub" srcdoc="<button data-qa=inner>Inner</button>"></iframe>')
            const leaf=p.frameLocator('[name="child"]').locator("button")
            const el=await leaf.elementHandle(),owner=await el.ownerFrame(),outer=await owner.frameElement()
            const normal=await leaf.normalize(),btn=p.locator("button")
            const out=[owner===p.frame("child"),await outer.ownerFrame()===p.mainFrame(),
                await outer.contentFrame()===owner,await normal.textContent(),(await btn.normalize()).toString()]
            selectors.setTestIdAttribute("data-qa")
            const custom=await leaf.normalize()
            out.push(custom.toString(),await custom.textContent(),(await p.locator("input").normalize()).toString())
            await p.locator("iframe").evaluate(f=>f.name="renamed")
            out.push(await el.ownerFrame()===owner,await el.textContent(),await el.evaluate(n=>n.textContent),
                await (await el.getProperty("tagName")).jsonValue())
            let missing=false
            try{await p.locator(".absent").normalize()}catch(e){missing=true}
            out.push(missing)
            await p.evaluate(()=>window.taps=0)
            const pick=()=>p.pickLocator({timeout:18000}).catch(e=>e.message)
            const pending=pick()
            await p.locator("[data-cyberhand-picker],x-pw-glass").first().waitFor({state:"attached"})
            const box=await btn.boundingBox()
            await p.mouse.move(box.x+4,box.y+5)
            await p.mouse.click(box.x+4,box.y+5)
            const selected=await pending
            if(typeof selected==="string")throw new Error(selected)
            out.push(await p.evaluate(()=>window.taps))
            await selected.click()
            out.push(await p.evaluate(()=>window.taps))
            const cancel=pick()
            await p.cancelPickLocator()
            return [...out,await cancel]
        }finally{
            await p.close()
            await page.bringToFront()
        }
    }""")["result"]
    assert row==[True,True,True,"Inner","getByTestId('go')","getByTestId('sub').contentFrame().getByTestId('inner')",
                 "Inner","getByTestId('note')",True,"Inner","Inner","BUTTON",True,0,1,"Locator picking was cancelled"],row
    print("Remote picker, frame owners, normalized selectors and per-run test IDs passed.")


def check_channel_inputs(peer, tab, origin, *, official=False):
    """One context subscription feeds separate tab histories and owners."""
    peer("tab-select",tab)
    peer("goto","/recorder")
    peer("recording-start")
    peer("run-code","async page=>page.recording.stop()",fail=True)
    peer("run-code",'async page=>{await page.locator("#secret").fill("private-value")}')
    saved=peer("recording-stop")["result"]
    assert saved["inputs"]==["secret1"] and "private-value" not in saved["code"],saved
    peer("run-code",'async page=>{await page.recording.start();throw new Error("interrupted")}',fail=True)
    peer("recording-read",fail=True)
    first,second=peer("run-code",r"""async page=>{
        const other=await page.context().newPage("/first")
        await page.recording.start()
        await other.recording.start()
        await page.getByLabel("Message").pressSequentially("abc")
        await other.getByLabel("Message").pressSequentially("xyz")
        await page.getByRole("button").click()
        const first=await page.recording.stop()
        await other.getByRole("button").click()
        const second=await other.recording.stop()
        await other.close()
        await page.bringToFront()
        return [first,second]
    }""")["result"]
    for row,path in [(first,"/recorder"),(second,"/first")]:
        assert not row["truncated"] and row["actions"]==3,row
        assert origin+path in row["code"] and row["code"].count(".click(")==1,row
        assert row["inputs"]==(["secret1"] if official else []),row
    assert "xyz" not in first["code"] and "abc" not in second["code"]
    peer("tab-new","/clean","--isolated-context=replay")
    peer("run-code",first["code"],'--arg={"secret1":"replacement"}')
    replay=peer("run-code",'''async page=>[await page.getByLabel("Message").inputValue(),
        await page.evaluate(()=>window.count),page.viewportSize().width]''')["result"]
    assert replay==["replacement" if official else "abc",1,690],replay
    peer("context-close","replay")
    peer("tab-select",tab)
    peer("goto","/first")
    print("Remote tab recordings, scoped cancellation and isolated replay passed.")


def check_channel_recordings(peer, folder, tab):
    """Exchange bytes only. Each peer has an independent output directory."""
    folder.mkdir()
    def guest(*args, **kwargs):
        return peer(*args, cwd=folder, **kwargs)
    guest("tab-select",tab)
    guest("goto","/first")
    check_har_navigation(peer,guest("eval","location.origin")["result"],folder)
    check_har_recording(guest,tab,folder)
    check_har_update(guest,tab,folder)
    check_har_attachments(guest,tab,folder)
    check_trace_network(guest,folder,tab)
    guest("run-code",r"""async page=>{
        const trace=page.context().tracing
        await trace.start({title:"First",snapshots:true,screenshots:true,sources:true})
        await trace.group("visit")
        await page.goto("/first")
        await trace.groupEnd()
        await page.waitForTimeout(200)
        await trace.stopChunk({path:"first.zip"})
        await trace.startChunk({title:"Second"})
        await page.goto("/other")
        await page.waitForTimeout(200)
        await trace.stop({path:"second.zip"})
    }""","--browser-root=trace-data")
    for name in ["first","second"]:
        with zipfile.ZipFile(folder/"trace-data"/(name+".zip")) as z:
            assert z.testzip() is None
            events=[json.loads(line) for line in z.read("trace.trace").splitlines()]
            kinds={e["type"] for e in events}
            assert {"frame-snapshot","screencast-frame"}<=kinds,kinds
            assert (b'"visit"' in z.read("trace.trace"))==(name=="first")
    print("Channel HAR and trace chunks with screenshots and DOM snapshots passed.")
    check_channel_casts(guest,folder)
    check_channel_movies(guest,folder,tab)


def check_channel_assertions(peer):
    """A failed remote condition carries evidence. Aborting one wait leaves the page usable."""
    receipt=peer("run-code",r"""async page=>{
        const p=await page.context().newPage()
        try{
            await p.setContent('<input type=checkbox checked><p>Hello</p><iframe srcdoc="<span>inner</span>"></iframe>')
            const x=p.locator("p")
            await expect(x).toHaveText("Hello",{timeout:1})
            await expect(p.getByRole("checkbox")).toBeChecked()
            await expect(p.frameLocator("iframe").locator("span")).toHaveText("inner")
            const controller=new AbortController()
            const reason=Error("interrupted")
            const pending=expect(x).toHaveText("never",{timeout:0,signal:controller.signal}).then(()=>false,e=>[e.name,e.cause===reason])
            await p.waitForTimeout(80)
            controller.abort(reason)
            const aborted=await pending
            await expect(x).toBeVisible({timeout:0})
            let invalid=false
            try{await expect(p.locator("css=div[")).not.toBeVisible({timeout:100})}catch(e){invalid=true}
            try{await expect(x).toHaveText("Missing",{timeout:120})}
            catch(e){return {row:e.matcherResult,aborted,invalid}}
        }finally{await p.close();await page.bringToFront()}
    }""")["result"]
    assert receipt["row"]["timedOut"] and receipt["row"]["actual"]=="Hello",receipt
    assert receipt["row"]["log"] and "Hello" in receipt["row"]["ariaSnapshot"],receipt
    assert receipt["invalid"] and receipt["aborted"]==["AbortError", True],receipt


def check_foreground_servers(executable,root,origin,engine):
    """Both foreground endpoints must also work from a standalone executable."""
    env=dict(os.environ, CYBERHAND_HOME=str(root/"home"), PATH="")
    for mode,extra in [("run-server",["--max-clients=2"]),("launch-server",["--browser="+engine])]:
        with subprocess.Popen([executable,mode,"--config=browser.json",*extra], env=env,cwd=root,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True) as svc:
            try:
                line=svc.stdout.readline()
                assert line.startswith(("Listening on ws://" if mode=="run-server" else "ws://")), line
                script="""
                    const engine = require(process.env.CH_TEST_PLAYWRIGHT_CORE)[process.argv[3]]
                    const assert = require('assert').strict
                    ;(async () => {
                      const port = new URL(process.argv[2]).port
                      const forward = process.argv[4] === 'run-server'
                      const [a,b] = await Promise.all([1,2].map(i => engine.connect(process.argv[1], {
                        exposeNetwork:forward && i === 1 ? 'local.playwright:'+port : undefined,
                        timeout:15000,launchOptions:{headless:true,executablePath:'client-path-must-not-launch'}
                      })))
                      try {
                        const p = await a.newPage()
                        const url = forward ? 'http://local.playwright:'+port+'/first' : process.argv[2]
                        await p.goto(url,{timeout:8000})
                        if (forward) assert.equal((await p.request.get(url,{timeout:5000})).status(),200)
                        assert.equal(await p.title(),'Local only')
                        assert.equal(b.contexts().length,0)
                        await a.close()
                        assert.equal(await (await b.newPage()).evaluate(()=>6*7),42)
                      } finally {await Promise.all([a.close(),b.close()])}
                    })().catch(e => { console.error(e); process.exitCode=1 })
                """
                subprocess.run(["node","-e",script,line.split()[-1],origin+"/first",engine,mode],check=True,timeout=45)
            finally:
                svc.stdin.close()
                assert svc.wait(timeout=20)==0
                assert not svc.stdout.read()


def check_forwarding(cli, catalog, origin, local):
    """The reserved hostname only reaches this test site via the connecting client."""
    import uuid
    from urllib.parse import urlencode, urlsplit

    browser = local["browser"]
    engine = browser["browserName"]
    source = Path(os.environ["CH_TEST_PLAYWRIGHT_CORE"]) / "cli.js"
    port = urlsplit(origin).port
    rule = f"local.playwright:{port}"
    url = f"http://{rule}/first"
    # The per-connection server can assign a different client to each
    # browser. Test mode lets it use our explicit, disposable executable.
    with subprocess.Popen(["node", source, "run-server", "--host", "127.0.0.1",
                           "--port", "0", "--path", "/" + uuid.uuid4().hex],
                          env=dict(os.environ, PWTEST_UNDER_TEST="1"),
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as peer:
        try:
            message = peer.stdout.readline().strip()
            assert message.startswith("Listening on ws://127.0.0.1:"), message
            endpoint = message.split()[-1] + "?" + urlencode({
                "launch-options": json.dumps(dict(browser["launchOptions"], headless=True))
            })
            # Use the dedicated handshake header from a named preset,
            # and exercise the URL form separately through the direct CLI.
            remote = {"browserName":engine, "wsEndpoint":message.split()[-1],
                      "wsLaunchOptions":dict(browser["launchOptions"], headless=True),
                      "exposeNetwork":rule}
            catalog.write_text(json.dumps({"presets":{"local":local, "forward":remote}}))
            rejected = cli('await ' + engine + '.connect({preset:"forward",exposeNetwork:"*"})',
                           entry="run", fail=True)
            assert "exposeNetwork" in json.dumps(rejected), rejected
            data = cli("""
                const b = await ENGINE.connect({preset:"forward"})
                const page = await b.newPage()
                await page.goto(args.url, {timeout:10000})
                const title = await page.title()
                await b.close()
                return title
            """.replace("ENGINE", engine), "--args=" + json.dumps({"url":url}), entry="run")
            assert data["result"] == "Local only", data
            cli("-s", "forward", "connect", endpoint, "--browser=" + engine,
                "--expose-network=" + rule)
            try:
                cli("-s", "forward", "tab-new", url, "--isolated-context=private")
                assert cli("-s", "forward", "title")["result"] == "Local only"
            finally:
                cli("-s", "forward", "detach")
        finally:
            peer.stdin.close()
            assert peer.wait(timeout=25) == 0
    print(engine, "client-side service forwarding and host permissions passed.")


def check_clients(cli,root,origin,config):
    """Connect through the same service as local sessions, without a driver."""
    engine=config["browser"]["browserName"]
    catalog=root/"home"/"browser.jsonc"
    catalog.parent.mkdir(exist_ok=True)
    local={**config,"allowBrowserBinding":True,"webmcp":engine!="webkit"}
    catalog.write_text(json.dumps({"presets":{"local":local}}))
    def run(code,fail=False):
        return cli(code.replace("ENGINE",engine),"--args="+json.dumps({"origin":origin}),entry="run",fail=fail)
    def host(*args,**kwargs):
        return cli("-s","client-host",*args,**kwargs)
    def peer(*args,**kwargs):
        return cli("-s","guest",*args,**kwargs)
    server=host("launch-server","--preset=local")
    address=server["result"]["endpoint"]
    try:
        # An address alone is a grant only for a direct CLI call. A model
        # needs either a matching preset or the publishing run's identity.
        denied=run("await ENGINE.connect("+json.dumps(address)+")",fail=True)
        assert "wsEndpoint" in json.dumps(denied)
        guest=peer("connect",address,"--browser="+engine)
        assert guest["transport"]=="playwright" and guest["result"]["contexts"]=={}
        assert guest["browserId"]!=server["browserId"] and address not in json.dumps(guest)
        peer("context-new","same")
        page=peer("tab-new",origin+"/first","--isolated-context=same")
        assert peer("title")["result"]=="Local only"
        peer("title","--browser-id="+server["browserId"],fail=True)
        peer("title",owner="other",fail=True)
        peer("detach")
        assert host("server-status")["result"]["bound"]
        remote={"browser":{"browserName":engine,"wsEndpoint":address,"contextOptions":{
            "baseURL":origin,"viewport":{"width":690,"height":478}}}}
        catalog.write_text(json.dumps({"presets":{"local":local,"remote":remote}}))
        peer("connect","--preset=remote")
        assert address not in json.dumps([peer("get-config"),cli("list","--all")])
        peer("context-new","same")
        second=peer("tab-new","/first","--isolated-context=same")
        assert page["tab"]!=second["tab"] and peer("eval","innerWidth")["result"]==690
        peer("title","--tab="+page["tab"],fail=True)
        check_reusable_context(peer)
        check_independent_requests(peer, False)
        check_channel_cdp(cli,peer,engine,origin)
        if engine=="chromium":check_channel_tracing(peer,root/"ch-timeline")
        check_channel_callbacks(peer)
        check_channel_coverage(peer,engine)
        check_locator_handlers(peer)
        check_dialog_events(peer)
        check_channel_routes(peer)
        check_channel_requests(peer)
        check_socket_events(peer)
        check_workers(peer)
        check_socket_routes(peer)
        check_download_stream(peer,root,second["tab"])
        check_upload_stream(peer,root,second["tab"])
        check_file_events(peer,root,second["tab"])
        check_webmcp(peer,engine)
        check_channel_locators(peer)
        check_web_assertions(peer)
        check_channel_assertions(peer)
        check_image_expectations(peer,root,"ch-shots")
        check_locator_defaults(peer)
        check_selector_engines(peer,root)
        check_channel_inputs(peer,second["tab"],origin)
        check_channel_recordings(peer,root/"ch-recordings",second["tab"])
        peer("close")
        run('await ENGINE.connect({preset:"remote",headers:{foo:"bar"}})',fail=True)
        run('await ENGINE.connect({preset:"remote",wsEndpoint:"ws://127.0.0.1:1/other"})',fail=True)
        result=run("""
            const b=await ENGINE.connect({preset:"remote"}), events=[]
            b.once("disconnected",()=>events.push("done"))
            const empty=b.contexts().length===0
            const c=await b.newContext({name:"private"})
            const p=await c.newPage()
            const response=await p.goto("/first")
            await p.getByLabel("Message").fill("channel")
            const row=await p.find("Submit",{interactive:true})
            const text=await p.locator(row.nodes.find(n=>n.name==="Submit").ref).innerText()
            const out=[empty,b.isConnected(),b.browserType().name(),p.context()===c,
                response.status(),await p.evaluate(()=>innerWidth),await p.locator("input").inputValue(),text]
            await c.close()
            await b.close()
            return [...out,b.isConnected(),events]
        """)
        assert result["result"]==[True,True,engine,True,200,690,"channel","Submit",False,["done"]],result
    finally:
        host("server-close")
    result=run("""
        const s=await ENGINE.launchServer({preset:"local"})
        const a=await ENGINE.connect(s.wsEndpoint()), b=await ENGINE.connect({wsEndpoint:s.wsEndpoint()})
        const x=await a.newContext({name:"test"}), y=await b.newContext({name:"test"})
        const left=await x.newPage(args.origin),right=await y.newPage(args.origin)
        await left.evaluate(()=>localStorage.setItem("token","left"))
        await a.close()
        const out=[b.contexts().length,await right.evaluate(()=>localStorage.getItem("token")),await right.title()]
        await b.close()
        await s.close()
        return out
    """)
    assert result["result"]==[1,None,"Local only"],result
    result=run("""
        const b=await ENGINE.launch({preset:"local"})
        await b.page().goto("/first")
        const link=await b.bind("Published")
        const client=await ENGINE.connect(link.endpoint)
        const [ctx]=client.contexts(), [p]=ctx.pages()
        const ok=p.context()===ctx && client.contexts().length===1
        await p.getByLabel("Message").fill("borrowed")
        await client.close()
        await b.unbind()
        const text=await b.page().getByLabel("Message").inputValue()
        await b.close()
        return [ok,text]
    """)
    assert result["result"]==[True,"borrowed"], result
    print("Playwright CLI, script, preset, isolated and shared connections passed.")
    # The optional test peer runs outside the isolated CLI environment.
    # Its stdin owns its lifetime even when a browser assertion fails.
    if os.environ.get("CH_TEST_PLAYWRIGHT_CORE"):
        fixture=Path(__file__).resolve().parent.parent/"crates/computer-use/tests/browser_client.cjs"
        env=dict(os.environ,CH_BROWSER_EXECUTABLE=config["browser"]["launchOptions"]["executablePath"])
        with subprocess.Popen(["node",fixture,engine],env=env,stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE,text=True) as source:
            try:
                endpoint=source.stdout.readline().strip()
                assert endpoint.startswith("ws://127.0.0.1:")
                remote["browser"]["wsEndpoint"]=endpoint
                catalog.write_text(json.dumps({"presets":{"local":local,"remote":remote}}))
                # launchServer already owns its browser. Do not silently
                # continue when the requested client network is absent.
                denied = peer("connect", "--preset=remote", "--expose-network=local.playwright:3000", fail=True)
                assert "does not support exposeNetwork" in json.dumps(denied), denied
                peer("connect","--preset=remote")
                peer("context-new","same")
                remote_page=peer("tab-new",origin+"/first","--isolated-context=same")
                check_reusable_context(peer)
                check_independent_requests(peer, True)
                check_channel_cdp(cli,peer,engine,origin)
                if engine=="chromium":check_channel_tracing(peer,root/"pw-timeline")
                check_channel_callbacks(peer)
                check_channel_coverage(peer,engine)
                check_locator_handlers(peer)
                check_dialog_events(peer)
                check_channel_routes(peer)
                check_channel_requests(peer)
                check_socket_events(peer)
                check_workers(peer)
                check_socket_routes(peer)
                check_download_stream(peer,root,remote_page["tab"])
                check_upload_stream(peer,root,remote_page["tab"])
                check_file_events(peer,root,remote_page["tab"],official=True)
                check_webmcp(peer,engine)
                check_channel_locators(peer)
                check_web_assertions(peer)
                check_channel_assertions(peer)
                check_image_expectations(peer,root,"pw-shots")
                check_locator_defaults(peer)
                check_selector_engines(peer,root)
                check_channel_inputs(peer,remote_page["tab"],origin,official=True)
                check_channel_recordings(peer,root/"pw-recordings",remote_page["tab"])
                peer("close")
            finally:
                source.stdin.close()
                assert source.wait(timeout=25)==0
        check_forwarding(cli, catalog, origin, local)
        print("Official Playwright server and isolated CyberHand scripts passed.")


def check_browser_packages(cli, root):
    """Planning and initializing guides must work without a driver or downloads."""
    import zipfile
    cli("install","--skills")
    cli("install","--skills=claude")
    for name in [".agents", ".claude"]:
        assert (root/name/"skills"/"cyberhand-cli"/"SKILL.md").is_file()
    assert (root/".playwright-cli"/".gitignore").read_text().strip() == "*"
    assert cli("install-browser","--list")["result"]["channels"].keys() >= {"chromium","firefox","webkit"}
    plan=cli("install-browser","chromium","--only-shell","--dry-run")["result"]
    assert [item["browser"] for item in plan["packages"]] == ["chromium-headless-shell"]
    cli("install-browser","--only-shell","--no-shell","--dry-run",fail=True)
    cli("install-browser","chromium","--dryrun",fail=True)
    package=root/"unsafe.zip"
    with zipfile.ZipFile(package,"w") as z:
        z.writestr("../outside","fail")
    failed=cli("install-browser","chromium","--archive="+str(package),fail=True)
    assert "archive member" in failed["error"],failed
    assert not (root/"home"/"browser"/"targets"/"chromium"/"outside").exists()
    assert not (root/"home"/"browser"/"targets"/"chromium"/"current").exists()
    cli("install-browser","chromium","--archive="+str(package),"--sha256="+"0"*64,fail=True)
    print("Browser installation preview, skills and invalid archive checks passed.")


def check_owned_cleanup(cli, root):
    """Neither a remote connection nor another owner's profile belongs to cleanup."""
    def saved(*args, **kwargs):
        return cli("-s","saved",*args,**kwargs)
    def preview(**kwargs):
        return saved("delete-data","--dry-run",**kwargs)["result"]
    assert not preview()["existed"]
    saved("delete-data","--profile=.", "--dry-run", fail=True)
    saved("delete-data","--dryrun",fail=True)
    saved("kill-all","--dryrun",fail=True)
    saved("open","--persistent","--config=browser.json")
    try:
        saved("delete-data","--dry-run",fail=True)
        assert not preview(owner="beta")["existed"]
        assert not cli("kill-all","--dry-run",owner="beta")["result"]["sessions"]
        saved("bind","Cleanup","--isolated")
        cli("-s","external","attach","Cleanup")
        try:
            before=cli("kill-all","--dry-run")["result"]
            assert before["killed"] == 0 and [s["session"] for s in before["sessions"]] == ["saved"], before
            assert cli("-s","external","kill-all","--dry-run")["result"]["sessions"] == []
            assert saved("info")["browserId"] == before["sessions"][0]["browserId"]
        finally:
            cli("-s","external","detach")
    finally:
        saved("close")
    assert preview()["existed"] and not preview()["deletedUserDataDir"]
    assert not cli("delete-data","--browser=firefox","--dry-run","--session=saved")["result"]["existed"]
    assert len(list((root/"home"/"browser"/"profiles").glob("*/CyberHand.lock"))) >= 1
    print("Owned browser cleanup preview, locked profile and connection isolation passed.")


def check_direct_options(cli,start,root):
    """Page setup belongs to a tab. Search and file outputs use the resulting page."""
    hooks = root / "direct-hooks"
    hooks.mkdir()
    (hooks / "seed.js").write_text("window.seed = (window.seed || 0) + 1")
    (hooks / "page.ts").write_text("""
        export default async ({ page }) => {
            let count: number = 0
            const title = page.title.bind(page)
            page.title = async () => (++count) + ':' + await title()
        }
    """)
    config = json.loads((root / "browser.json").read_text(encoding="utf-8"))
    config["browser"].update(initScript=["seed.js"], initPage=["page.ts"])
    (hooks / "browser.json").write_text(json.dumps(config), encoding="utf-8")
    cli("open","/first","--config=direct-hooks/browser.json")
    try:
        assert cli("eval","window.seed")["result"] == 1
        assert cli("title")["result"].startswith("1:")
        assert cli("run-code","async page => page.title()")["result"].startswith("2:")
        assert cli("return await page.title()",entry="run")["result"].startswith("3:")
        cli("tab-new","/first")
        assert cli("title")["result"].startswith("1:")
        assert cli("eval","window.seed")["result"] == 1
        assert cli("get-config")["result"]["idleTimeout"] == 3_600_000
        config = cli("config-print")["result"]
        assert config["timeouts"]["idle"] == 3_600_000 and config["browser"]["isolated"]
        assert config["browser"]["contextOptions"]["viewport"]["width"] == 877
        buttons = "".join(f'<button id="b{i}">{name}</button>' for i, name in enumerate(
            ["first hit", "two", "three", "four", "five", "six", "second hit"]))
        cli("set-content", "<title>Names</title><main>"+buttons+"</main>")
        process = start("--raw","eval","document.title")
        stdout,stderr = process.communicate(timeout=15)
        assert process.returncode == 0 and not stderr and stdout.strip() == b"Names", (stdout, stderr)
        assert cli("eval","document.title","--format=json")["result"] == '"Names"'
        assert cli("eval","async el=>el.textContent","#b0","--format=string")["result"] == "first hit"
        result = cli("eval","new Map([['count',3n]])")["result"]
        assert "Map(1)" in result and "3n" in result, result
        cli("eval","document.querySelector('#b0').onclick=e=>window.keys=[e.altKey,e.shiftKey];true")
        cli("click","#b0","--modifiers=Alt","--modifiers=Shift")
        assert cli("--json","eval","window.keys")["result"] == [True, True]
        result = cli("find","--regex=/hit/i","--interactive","--max-results=1")["result"]
        names = [node.get("name") for node in result["nodes"]]
        assert result["truncated"] and "first hit" in names and "second hit" not in names, result
        cli("find","hit","--max-results=0",fail=True)
        for args, suffix, mime in [(("eval","document.title"),".txt","text/plain"),
                                   (("snapshot",),".json","application/json"),
                                   (("aria-snapshot",),".yml","application/yaml")]:
            receipt = cli(*args,"--filename=<auto>")["result"]
            path = Path(receipt["path"])
            assert path.suffix == suffix and receipt["mime"] == mime, receipt
            data = path.read_text(encoding="utf-8")
            if suffix == ".txt":
                assert data == "Names"
            elif suffix == ".json":
                assert json.loads(data)["nodes"]
            else:
                assert "first hit" in data
    finally:
        cli("close")


def check_servers(cli,root,origin,config):
    import socket
    from urllib.parse import urlsplit
    def retired(address):
        parts=urlsplit(address)
        with socket.socket() as probe:
            probe.settimeout(1)
            assert probe.connect_ex((parts.hostname,parts.port))!=0
    # Only the explicitly authorized preset can lend its existing pages.
    # Launching one server per controller must not publish its address in
    # any session list, even to a local inspector using --all.
    presets=root/"home"/"browser.jsonc"
    presets.parent.mkdir(exist_ok=True)
    presets.write_text(json.dumps({"presets":{"test":config,"publish":{**config,"allowBrowserBinding":True}}}))
    def host(*args,**kw):
        return cli("-s","host",*args,**kw)
    def script(code,fail=False):
        return cli(code,entry="run",fail=fail)
    host("launch-server","--host=0.0.0.0","--preset=test",fail=True)
    first=host("launch-server","--preset=test","--port=0")
    assert first["result"]["isolated"] and first["result"]["pid"]>0
    address=first["result"]["endpoint"]
    assert address.startswith("ws://127.0.0.1:")
    assert host("server-status")["result"]==dict(bound=True,dedicated=True,clients=0)
    assert address not in json.dumps(cli("list","--all",owner="beta"))
    host("server-close",owner="beta",fail=True)
    # The page copies seed into early in its first inline script. A
    # late initializer or an accidental local launch fails this check.
    (root/"prepare-peer.ts").write_text(
        "export default async ({page})=>{await page.addInitScript(()=>{window.seed=17})}")
    remote={"sessionName":"reader","browser":{"isolated":True,
            "remoteEndpoint":{"endpoint":address,"timeout":8000},
            "initPage":["prepare-peer.ts"],"contextOptions":{"baseURL":origin}}}
    (root/"remote.json").write_text(json.dumps(remote))
    reader=cli("open","/first","--config=remote.json")
    assert reader["session"]=="reader" and reader["transport"]=="playwright",reader
    assert cli("-s","reader","eval","window.early")["result"]==17
    cli("-s","reader","close")
    # Attachment alone must not manufacture a page or a context.
    attached=cli("attach","--config=remote.json")
    assert attached["transport"]=="playwright" and not attached["result"]["contexts"]
    cli("-s","reader","detach")
    host("server-close","--browser-id="+first["browserId"])
    retired(address)
    host("open",origin+"/first","--preset=test")
    address=host("bind","Private","--port=0","--metadata={\"type\":\"test\"}")["result"]["endpoint"]
    assert any(s.get("binding")=="Private" for s in cli("list")["sessions"])
    assert "Private" not in json.dumps(cli("list","--all",owner="beta"))
    cli("attach","Private",owner="beta",fail=True)
    cli("attach","Private","--endpoint="+address,fail=True)
    cli("-s","second","open","--preset=test")
    cli("-s","second","bind","Private","--isolated")
    duplicate=cli("-s","reader","attach","Private",fail=True)
    assert "ambiguous" in duplicate["error"],duplicate
    cli("-s","second","close")
    reader=cli("-s","reader","attach","Private")
    assert cli("-s","reader","get-config")["result"]["idleTimeout"] == 0
    cli("-s","reader","detach","--close-tabs",fail=True)
    assert cli("-s","reader","info")["browserId"] == reader["browserId"]
    cli("-s","reader","detach")
    guest=cli("attach","Private")
    assert guest["session"]=="Private" and guest["browserId"] != host("info")["browserId"]
    cli("-s","Private","detach")
    peer=cli("-s","reader","attach","--endpoint="+address)
    assert peer["transport"]=="playwright" and address not in json.dumps(peer)
    cli("-s","reader","detach")
    host("bind","Again",fail=True)
    script('await browser.session("host").unbind()',fail=True)
    host("unbind")
    assert host("eval","location.pathname")["result"]=="/first"
    script('await browser.session("host").bind("Private",{allowBrowserBinding:true})',fail=True)
    result=script("""
        const b=browser.session("host")
        const out=await b.bind("Isolated",{isolated:true})
        const before=(await b.action("server-status")).bound
        await b.unbind()
        return [out.isolated,before,(await b.action("server-status")).bound]
    """)
    assert result["result"]==[True,True,False]
    host("close")
    host("open","--preset=publish")
    assert script('return !!(await browser.session("host").bind("Authorized")).endpoint')["result"]
    assert not host("server-status")["result"]["bound"]
    host("close")
    answer=script("""
        const s=await chromium.launchServer({preset:"test",port:0})
        let count=0
        s.once("close",()=>count++)
        const closing=s.waitForEvent("close")
        await s.close()
        await closing
        await s.close()
        return [s.wsEndpoint().startsWith("ws://127.0.0.1:"),s.process().pid>0,s.isClosed(),count]
    """)
    assert answer["result"]==[True,True,True,1]
    script('await chromium.launchServer({preset:"test",session:"held",wsPath:"known"})',fail=True)
    retired(script('return (await chromium.launchServer({preset:"test",session:"held"})).wsEndpoint()')["result"])
    script('await chromium.launchServer({preset:"test",session:"held"});throw new Error("end")',fail=True)
    assert all(r["session"] not in {"host","held"} for r in cli("list")["sessions"])
    print("Server launch, preset grants, private endpoints, script close and cleanup passed.")


def check(folder, binary, server, engine=None):
    root = Path(folder)
    executable = root / binary.name
    shutil.copy2(binary, executable)
    origin = "http://127.0.0.1:" + str(server.server_port)
    config = {
        "browser": {
            "browserName": engine or "chromium",
            "launchOptions": {"executablePath": os.environ["CH_TEST_" + (engine or "browser").upper()]},
            "contextOptions": {
                "viewport": {"width": 877, "height": 533},
                "baseURL": origin,
            },
        }
    }
    (root / "browser.json").write_text(json.dumps(config), encoding="utf-8")

    def start(*args, owner="alpha", entry="browser", cwd=root):
        env = dict(os.environ, CYBERHAND_HOME=str(root / "home"),
                   CYBERHAND_BROWSER_CONTROLLER=owner, PATH="", TEMP=str(root), TMP=str(root), TMPDIR=str(root))
        return subprocess.Popen([executable, entry, *args], env=env, cwd=cwd,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def cli(*args, fail=False, **kw):
        process = start(*args, **kw)
        stdout, stderr = process.communicate(timeout=45)
        assert not stderr, (args, stderr)
        assert stdout, (args, process.returncode)
        row = json.loads(stdout)
        assert (row["status"] == "error") == fail == (process.returncode != 0), (args, row)
        return row

    try:
        check_clients(cli,root,origin,config)
        if os.environ.get("CH_TEST_PLAYWRIGHT_CORE") and not engine:
            check_foreground_servers(executable,root,origin,"chromium")
        if engine:
            if engine=="firefox":
                # Juggler persists both preferences in this profile.
                # The second controller must start without the testing API.
                for enabled in (True,False):
                    cli("open","/first","--config=browser.json","--profile=ff-webmcp",
                        *(["--webmcp"] if enabled else []))
                    actual=cli("eval","typeof navigator.modelContext?.getTools")["result"]
                    cli("close")
                    assert (actual=="function")==enabled,(enabled,actual)
            a = cli("open", "/first", "--config=browser.json",*(["--webmcp"] if engine=="firefox" else []))
            check_webmcp(cli,engine)
            check_browser_proxy(cli, root, origin)
            check_inspector(cli, root, a["tab"])
            check_native_video(cli, root, server, origin, a["tab"])
            check_string_evaluation(cli)
            check_context_debugger(cli,start,root)
            check_targeted_input(cli)
            check_web_assertions(cli)
            check_locator_handlers(cli)
            check_aria_snapshots(cli)
            check_normalize(cli, a["tab"])
            check_picker(cli, a["tab"])
            check_persistent_context(cli, root, config, engine or "chromium")
            check_screenshots(cli, root, engine or "chromium")
            check_file_assertions(cli, root)
            check_selector_engines(cli, root)
            check_permissions(cli)
            if engine=="webkit":
                check_location_revocation(cli)
            check_emulation(cli)
            check_media(cli, a["tab"], engine)
            check_devices(cli, a["tab"], engine)
            check_recording(cli, root, a["tab"], origin)
            check_clock(cli, a["tab"])
            if engine=="firefox":
                check_initial_viewport(cli)
            check_init_scripts(cli)
            check_workers(cli)
            check_socket_routes(cli)
            check_download_stream(cli, root, a["tab"])
            check_upload_stream(cli, root, a["tab"])
            check_network(cli, origin, a["tab"])
            check_route_files(cli, root)
            check_har_replay(cli, origin, a["tab"], root)
            check_har_recording(cli, a["tab"], root)
            check_har_attachments(cli, a["tab"], root)
            check_har_fields(cli, a["tab"], root, engine or "chromium")
            check_har_update(cli, a["tab"], root)
            check_api_tracing(cli, origin, a["tab"], root)
            check_trace_network(cli, root, a["tab"])
            check_trace_files(cli, root, origin)
            check_popup_commit(cli, origin)
            check_page_lifecycle(cli, a["tab"])
            check_dialog_events(cli)
            check_dialog_isolation(cli, a["tab"])
            check_context_cookies(cli, engine, a["tab"])
            check_storage_copy(cli, a["tab"], engine)
            check_database_state(cli, a["tab"], engine)
            if engine=="firefox":
                check_origin_storage(cli, a["tab"], engine)
            return
        check_browser_packages(cli,root)
        check_owned_cleanup(cli,root)
        check_direct_options(cli,start,root)
        check_servers(cli,root,origin,config)
        check_request_timing(cli, origin)
        check_api_proxy(cli, root, origin)
        check_browser_proxy(cli, root, origin)
        check_http_headers(cli,root,origin)
        standalone=cli("""
            const api=await request.newContext({baseURL:args.origin,extraHTTPHeaders:{"x-context":"api"}})
            const login=await api.get("/api-login")
            await expect(login).toBeOK()
            const r=await api.get("/headers")
            const sent=await r.json()
            const data=await api.post("/echo",{data:{sent:true}})
            const form=await api.put("/echo",{form:{name:"a b",n:2}})
            const qs=await api.get("/query?old=1",{params:{search:"one two",n:7}})
            const multi=await api.post("/echo",{multipart:{f:{name:"x.txt",mimeType:"text/plain",buffer:new TextEncoder().encode("test file")}}})
            const body=await multi.text()
            const headers=login.headersArray().filter(p=>p.name==="Set-Cookie")
            const state=await api.storageState()
            await api.clearCookies({name:/^SECRET$/i})
            const changed=await api.cookies()
            const clone=await request.newContext({storageState:state})
            const copied=await clone.cookies(args.origin)
            const bytes=await (await api.get("/bytes")).body()
            const zipped=await (await api.get("/compressed")).text()
            if(await (await api.get("/brotli")).text()!==zipped)throw Error("Brotli response mismatch")
            await login.dispose()
            let disposed=false,failed=false,timeout=false
            try{await login.text()}catch{disposed=true}
            try{await api.get("/invalid",{failOnStatusCode:true})}catch{failed=true}
            try{await api.get("/api-slow",{timeout:100})}catch{timeout=true}
            // A pending HTTP response must leave the interpreter and
            // the same client's cookie jar available to another call.
            const controller=new AbortController()
            const reason=Error("cancel this request")
            const signal=AbortSignal.any([controller.signal,AbortSignal.timeout(30000)])
            const slow=api.get("/api-slow",{signal}).then(()=>false,e=>e.name==="AbortError" && e.cause===reason)
            await api.cookies()
            controller.abort(reason)
            if(!await slow)throw Error("request did not abort")
            const timed=await api.get("/api-slow",{signal:AbortSignal.timeout(35)})
                .then(()=>false,e=>e.name==="AbortError" && e.cause.name==="TimeoutError")
            if(!timed)throw Error("deadline did not abort request")
            const redirect=await api.get("/redirect",{maxRedirects:0})
            const following=await api.get("/redirect")
            const log=await following._fetchLog()
            if(log.length!==4 || log[0]!=="→ GET "+args.origin || log[3]!=="← 200 OK")
                throw Error("Unexpected standalone diagnostics "+JSON.stringify(log))
            const cross=await (await api.get("/cross",{headers:{"authorization":"test","x-secret":"secret"}})).json()
            const result=[headers.length,sent.cookie,sent["x-context"],data.status(),await data.json(),await form.text(),qs.url(),
                body.includes('filename="x.txt"') && body.includes("test file"),state.cookies.length,changed.length,copied.length,
                bytes.length,bytes[255],zipped,disposed,failed,timeout,redirect.status(),following.url(),
                cross.authorization??null,cross["x-secret"]??null,cross.cookie??null]
            await clone.dispose()
            await api.dispose()
            return result
        ""","--args="+json.dumps({"origin":origin}),entry="run")["result"]
        assert standalone==[2,"secret=one; other=two","api",201,{"sent":True},"name=a+b&n=2",origin+"/query?old=1&search=one+two&n=7",
                            True,2,1,2,256,255,"decoded",True,True,True,302,origin+"/headers",None,None,None],standalone
        print("Independent API cookies, requests, cross-origin redirect, payloads and disposal passed.")
        open_args = ["open", "/first", "--config=browser.json"]
        a = cli(*open_args, "--webmcp")
        check_webmcp(cli,"chromium")
        check_string_evaluation(cli)
        check_android(cli, root)
        check_cdp(cli, root, origin)
        check_cdp_sessions(cli, origin)
        check_chromium_tracing(cli, root)
        check_native_video(cli, root, server, origin, a["tab"])
        check_context_debugger(cli,start,root)
        check_auto_names(cli, root)
        check_targeted_input(cli)
        check_web_assertions(cli)
        check_locator_handlers(cli)
        check_aria_snapshots(cli)
        check_normalize(cli, a["tab"])
        check_picker(cli, a["tab"])
        check_persistent_context(cli, root, config, engine or "chromium")
        check_screenshots(cli, root, engine or "chromium")
        check_file_assertions(cli, root)
        check_selector_engines(cli, root)
        check_permissions(cli)
        check_emulation(cli)
        check_media(cli, a["tab"], engine)
        check_devices(cli, a["tab"], engine)
        check_coverage(cli, root, a["tab"])
        check_clock(cli, a["tab"])
        check_credentials(cli, root, a["tab"])
        check_origin_storage(cli, a["tab"])
        check_page_storage(cli, a["tab"])
        check_locator_defaults(cli)
        check_scoped_locators(cli, a["tab"])
        check_file_events(cli, root, a["tab"])
        check_download_stream(cli, root, a["tab"])
        check_upload_stream(cli, root, a["tab"])
        check_database_state(cli, a["tab"])
        check_browser_root(cli, root, a["tab"])
        assert cli("eval", "window.first")["result"] == [877, None]
        check_network(cli, origin, a["tab"])
        check_route_files(cli, root)
        check_har_replay(cli, origin, a["tab"], root)
        check_har_recording(cli, a["tab"], root)
        check_har_attachments(cli, a["tab"], root)
        check_har_fields(cli, a["tab"], root, engine or "chromium")
        check_har_update(cli, a["tab"], root)
        check_api_tracing(cli, origin, a["tab"], root)
        check_trace_network(cli, root, a["tab"])
        check_trace_files(cli, root, origin)
        check_popup_commit(cli, origin)
        check_page_lifecycle(cli, a["tab"])
        check_dialog_events(cli)
        check_dialog_isolation(cli, a["tab"])
        check_context_cookies(cli, engine, a["tab"])
        check_storage_copy(cli, a["tab"], engine)
        api = cli("run-code", """async page=>{
            const api=page.request
            const ctx=page.context()
            if(ctx.request!==api)throw Error("unexpected request context")
            await api.get("/api-login")
            const visible=await page.evaluate(()=>document.cookie)
            await page.evaluate(()=>{document.cookie="fromBrowser=yes; Path=/"})
            const sent=await (await api.get("/headers")).json()
            const origin=new URL(await page.currentURL()).origin
            const seed={cookies:[{name:"isolated",value:"copy",domain:"127.0.0.1",path:"/"}],origins:[]}
            const fresh=await browser.newContext({storageState:seed})
            const first=await (await fresh.request.get("/headers")).json()
            if(first.cookie!=="isolated=copy")throw Error("API seed missing")
            await fresh.request.clearCookies()
            if((await fresh.cookies()).length || fresh.pages().length)throw Error("unexpected cookie or tab")
            await fresh.request.addCookies([{url:origin,name:"temp",value:"yes"}])
            if((await fresh.cookies())[0].name!=="temp")throw Error("not set before first tab")
            await fresh.request.clearCookies()
            const second=await fresh.newPage("/other")
            const isolated=await (await second.request.get("/headers")).json()
            await fresh.close()
            await page.bringToFront()
            await page.route("**/headers",async route=>{
                const response=await route.fetch({headers:{"x-edited":"value"}})
                const headers=await response.json()
                await route.fulfill({response,status:203,json:{edited:headers["x-edited"]}})
            })
            const value=await page.evaluate(async()=>{const r=await fetch("/headers");return [r.status,await r.json()]})
            await page.route("**/bytes",async route=>route.fulfill({response:await route.fetch()}))
            const byte=await page.evaluate(()=>fetch("/bytes").then(r=>r.arrayBuffer()).then(b=>new Uint8Array(b)[128]))
            await api.clearCookies()
            await page.unrouteAll()
            return [visible,sent.cookie.includes("secret=one"),sent.cookie.includes("fromBrowser=yes"),isolated.cookie??null,value,byte]
        }""")["result"]
        assert api==["other=two",True,True,None,[203,{"edited":"value"}],128],api
        print("Shared API cookie jar, isolated context, route.fetch and response reuse passed.")
        available = cli("eval", "typeof (document.modelContext ?? navigator.modelContext)?.registerTool")["result"]
        if available == "function":
            cli("eval", """(document.modelContext ?? navigator.modelContext).registerTool({name:"fixture_echo",description:"Local echo",
                inputSchema:{type:"object",properties:{word:{type:"string"}}},
                execute:async({word})=>({content:[{type:"text",text:word}]})})""")
            tools = cli("webmcp-list")["result"]["tools"]
            item = next(t for t in tools if t["name"] == "fixture_echo")
            called = cli("webmcp-call", item["name"], "--frame="+item["frameId"], '--params={"word":"local reply"}')
            assert called["result"]["untrusted"] and "local reply" in str(called["result"])
            cli("goto", "/first")
            assert cli("webmcp-list")["result"]["tools"] == []
            cli("webmcp-call", item["name"], "--tool-id="+item["toolId"], fail=True)
            print("WebMCP registration and invocation passed.")
        else:
            raise AssertionError("WebMCP registration is unavailable.")
        # The embedded interpreter speaks only to the Rust host. Keep a
        # live page handle across a selection change in a second context.
        result = cli("run-code", """async page=>{
            const message=page.getByRole("textbox",{name:/message/i})
            await message.fill("before")
            await expect(message).toHaveValue("before")
            const ctx=await browser.newContext({viewport:{width:712,height:500}})
            const second=await ctx.newPage("/second")
            await second.getByLabel("Message").fill("different")
            const values=[await message.inputValue(),await second.locator("input").inputValue(),
                          await second.evaluate((arg)=>innerWidth+arg,1),page.url()]
            await ctx.close()
            await page.bringToFront()
            return values
        }""")
        assert result["result"] == ["before", "different", 713, origin+"/first"], result
        handles=cli("run-code","""async page=>{
            const graph=await page.evaluate(()=>{
                const item={date:new Date(123),re:/ab/i,empty:undefined,value:NaN,bytes:new Uint8Array([7,9])}
                item.loop=item
                return item
            })
            if(graph.loop!==graph || graph.date.getTime()!==123 || !graph.re.test("AB") || graph.empty!==undefined ||
               !Number.isNaN(graph.value) || graph.bytes[1]!==9)throw Error("graph serialization failed")
            if(!await page.evaluate(g=>g.loop===g && Number.isNaN(g.value) && g.date.getTime()===123 && g.bytes[0]===7,graph))throw Error("graph arguments failed")
            const one=await page.evaluateHandle(()=>({value:4,nested:{name:"item"},arr:[3,7]}))
            const props=await one.getProperties()
            const arr=await props.get("arr").jsonValue()
            const nested=await one.getProperty("nested")
            const title=await nested.evaluate((n,s)=>n.name+s,"!")
            const sum=await page.evaluate(({a,b})=>a.value+b[0].value,{a:one,b:[one]})
            const first=await page.waitForSelector("input")
            const button=await page.$("button")
            await first.waitForElementState("stable",{timeout:3000})
            await first.fill("pinned")
            const form=await page.evaluate(({field,button})=>field.value+button.textContent,{field:first,button})
            const all=await page.locator("input,button").evaluateAll((items,s)=>items.map(x=>s+x.tagName),"!")
            const names=await Promise.all((await page.$$("input,button")).map(h=>h.evaluate(e=>e.localName)))
            const absent=await page.$(".absent")
            const detached=await page.locator("input").evaluateHandle(el=>el)
            await detached.evaluate(e=>{e.replaceWith(e.cloneNode())})
            // The replacement is still visible, but the previous element
            // must immediately satisfy a hidden wait on its own handle.
            await first.waitForElementState("hidden",{timeout:1200})
            let stale=false,wrong=false,disposed=false,expired=false
            try{await first.fill("wrong",{timeout:300})}catch{stale=true}
            const original=await first.evaluate(el=>el.value)
            const other=await page.context().newPage("/elsewhere")
            try{await other.evaluate(v=>v.value,one)}catch{wrong=true}
            await other.close()
            await page.bringToFront()
            await nested.dispose()
            try{await nested.jsonValue()}catch{disposed=true}
            const waited=await page.waitForFunction(x=>({n:x+2}),40)
            const ok=await waited.jsonValue()
            await page.goto("/first")
            try{await one.jsonValue()}catch{expired=true}
            return [arr,title,sum,form,all,names,absent,stale,wrong,disposed,expired,original,ok,first.asElement()===first,one.asElement()]
        }""")["result"]
        assert handles==[[3,7],"item!",8,"pinnedSubmit",["!INPUT","!BUTTON"],["input","button"],None,True,True,True,True,"pinned",{"n":42},True,None],handles
        print("Remote object, element identity, nested arguments, tab scope and disposal passed.")
        realms=cli("run-code","""async page=>{
            const main=page.mainFrame()
            const address=new URL(page.url())
            address.hostname="localhost"
            address.pathname="/child"
            await page.evaluate(src=>new Promise(done=>{
                const f=document.createElement("iframe")
                f.src=src
                f.name="cross"
                f.onload=()=>done(true)
                f.style="margin:40px;border:8px solid green"
                document.body.append(f)
            }),address.href)
            const frame=page.frame("cross")||page.frame({url:/child/})
            if(!frame)throw Error("No frame "+JSON.stringify(page.frames().map(f=>[f.url(),f.name()])))
            const owner=await frame.frameElement()
            await frame.evaluate(()=>document.querySelector('button').onclick=()=>document.title="Clicked")
            await frame.getByRole("button").click()
            const handle=await frame.locator("input").elementHandle()
            let denied=false
            try{await page.evaluate(e=>e.value,handle)}catch{denied=true}
            const result=[frame.page()===page,main===frame.parentFrame(),main.childFrames().includes(frame),(await owner.contentFrame())===frame,
                await frame.title(),(await handle.ownerFrame())===frame,denied,frame.name(),page.frames().length]
            await page.frameLocator("iframe").locator("input").fill("inside")
            result.push(await frame.locator("input").inputValue())
            const original=page.url()
            for(const url of [address.origin+"/second",original,address.href]){
                const reply=await frame.goto(url,{timeout:5000})
                if(reply?.status()!==200 || reply.frame()!==frame || !(await reply.text()).includes("Local only"))
                    throw Error("Lost response during frame navigation")
                if(frame.url()!==url || page.url()!==original || page.frame("cross")!==frame || frame.isDetached())
                    throw Error("Renderer swap changed the frame or its parent")
            }
            let removed
            page.once("framedetached",f=>{removed=f})
            await owner.evaluate(el=>el.remove())
            await page.waitForTimeout(60)
            if(removed!==frame)throw Error("Lost detached frame identity")
            result.push(frame.isDetached(),page.frames().length)
            return result
        }""")["result"]
        assert realms==[True,True,True,True,"Clicked",True,True,"cross",2,"inside",True,1],realms
        print("Cross-origin frames, owner elements and trusted click passed.")
        check_init_scripts(cli)
        check_workers(cli)
        check_socket_routes(cli)
        check_recording(cli, root, a["tab"], origin)
        before=cli("snapshot")["result"]["id"]
        injection="</script><script>window.unsafe=1</script>"
        cli("tracing-start","--title="+injection,"--aria-snapshots","--screen-snapshots")
        cli("tracing-start",fail=True)
        cli("tracing-group","Checkout")
        cli("fill","input","trace value")
        delta=cli("snapshot","--since="+before)["result"]
        assert delta["base"]==before,delta
        cli("run-code",r"""async page=>{
            await page.evaluate(async()=>{
                console.log("visit trace")
                await fetch("/bytes").then(r=>r.arrayBuffer())
            })
            const ctx=await browser.newContext()
            const child=await ctx.newPage("/excluded")
            await child.evaluate(()=>console.log("excluded trace"))
            await child.getByLabel("Message").fill("excluded text")
            await ctx.close()
            await page.bringToFront()
        }""")
        cli("click",".no-such","--timeout=80",fail=True)
        cli("tracing-group-end")
        info=cli("tracing-stop-chunk","trace.zip")["result"]
        assert not info["truncated"] and info["actions"]>=5,info
        with zipfile.ZipFile(root/"trace.zip") as z:
            assert z.testzip() is None
            trace=z.read("trace.trace")
            assert b"excluded" not in trace and b"visit trace" in trace,trace[:500]
            rows=[json.loads(line) for line in trace.splitlines()]
            assert rows[0]["title"]==injection
            assert {"before","after","console","aria-snapshot","frame-snapshot","screencast-frame","screenshot"}<={r["type"] for r in rows},rows[:5]
            assert any(r.get("snapshot",{}).get("isMainFrame") and r["snapshot"]["html"][0]=="HTML" for r in rows)
            assert any(r.get("error") for r in rows)
            fill=next(r["callId"] for r in rows if r.get("parentId") and r.get("method")=="fill")
            assert any(r["type"]=="input" and r["callId"]==fill for r in rows)
            assert {r["phase"] for r in rows if r["type"]=="screenshot" and r["callId"]==fill}=={"before","action","after"}
            assert any(b"Message" in z.read(r["file"]) for r in rows if r["type"]=="aria-snapshot")
            assert all(z.read(r["file"]).startswith(b"\xff\xd8") for r in rows if r["type"] in ("screenshot","screencast-frame"))
            entries=[json.loads(line)["snapshot"] for line in z.read("trace.network").splitlines()]
            assert not any("excluded" in r["request"]["url"] for r in entries)
            body=next(r for r in entries if r["request"]["url"]==origin+"/bytes")["response"]["content"]
            assert z.read(body["_file"])==bytes(range(256))
            # All paths in the archive are fixed or content-addressed.
            assert all(n in ("index.html","trace.network","trace.trace") or
                       re.fullmatch(r"resources/[a-f0-9]{64}\.[a-z]+",n) for n in z.namelist())
            z.extractall(root/"viewer")
        cli("tracing-start-chunk","Second")
        cli("title")
        cli("tracing-stop","chunk.zip")
        with zipfile.ZipFile(root/"chunk.zip") as z:
            assert b"Second" in z.read("trace.trace") and b"Checkout" not in z.read("trace.trace")
        cli("tracing-stop",fail=True)
        # Exercise the extracted viewer through the local fixture. The
        # browser's file: navigation policy must stay in force.
        server.viewer=root/"viewer"
        cli("goto","/viewer/index.html")
        observed=cli("run-code", """async page=>{
            await page.getByRole("button",{name:"Network"}).click()
            return await page.evaluate(()=>[window.unsafe===undefined,document.querySelector("#title").textContent,document.querySelector("summary").textContent])
        }""")["result"]
        assert observed[0] and injection in observed[1] and "/bytes" in observed[2],observed
        cli("goto","/first")
        print("Trace chunks, errors, network bodies, snapshot cursors, context boundaries and offline viewer passed.")
        check_trace_viewer(cli,root)
        cli("goto","/first")
        for ext, fps in (("webm",15),("mp4",15),("webm",2),("mp4",2)):
            path=root/(f"clip{fps}."+ext)
            capture=cli("video-start",path.name,"--size=320x192",f"--fps={fps}")["result"]
            assert not path.exists()
            if fps==15:
                cli("video-start",fail=True)
                cli("tab-new","/other","--isolated-context=quiet")
                cli("video-stop",fail=True)
                cli("context-close","quiet")
                cli("tab-select",a["tab"])
                cli("video-show-actions","--cursor=none","--position=bottom-left","--duration=320","--highlight-style=outline: 2px solid red")
                cli("fill","input","visible")
                cli("click","button")
                cli("video-chapter","Review <script>","--duration=310","--description=Only here")
                cli("video-hide-actions")
            # At 2 fps this is usually the second image in the first
            # interval. No further paint is needed for it to persist.
            cli("eval","document.body.style.backgroundColor='rgb(254,0,0)'")
            cli("wait-for-timeout","200" if fps==15 else "1250")
            saved=cli("video-stop")["result"]
            assert capture["mime"]==saved["mime"]
            assert saved["mime"]=="video/"+ext and saved["frames"]>=(3 if fps==15 else 2) and saved["duration"]>=500
            assert saved["width"]==320 and saved["height"]==192 and saved["bytes"]==path.stat().st_size
            assert (b"V_VP9" if ext=="webm" else b"av01") in path.read_bytes()
            cli("video-start",path.name,fail=True)
            server.movie=path
            decoded=cli("run-code",r"""async (page,fps)=>await page.evaluate(async fps=>{
                const video=document.createElement("video")
                video.preload="auto"
                video.muted=true
                const content=await (await fetch("/movie")).blob()
                video.src=URL.createObjectURL(content)
                await new Promise((yes,no)=>{video.onloadeddata=yes;video.onerror=()=>no(new Error(video.error.message))})
                const canvas=document.createElement("canvas")
                canvas.width=video.videoWidth
                canvas.height=video.videoHeight
                const ctx=canvas.getContext("2d")
                const sample=()=>{ctx.drawImage(video,0,0);return [...ctx.getImageData(158,95,1,1).data]}
                const first=sample()
                await new Promise((yes,no)=>{
                    video.onseeked=yes
                    video.onerror=()=>no(new Error(video.error.message))
                    video.currentTime=fps===2 ? 0.85 : video.duration-0.08
                })
                const end=sample()
                URL.revokeObjectURL(video.src)
                return [video.videoWidth,video.videoHeight,video.duration,first,end]
            },fps)""",f"--arg={fps}")["result"]
            assert decoded[:2]==[320,192] and abs(decoded[2]-saved["duration"]/1000)<.12,decoded
            assert min(decoded[3][:3])>215 and decoded[4][0]>200 and decoded[4][1]<40,decoded
            cli("goto","/first")
        print("Real browser decoded and sought through VP9 WebM and AV1 MP4 recordings.")
        cli("run-code", 'async page=>browser.newContext({recordVideo:{dir:"blocked"}})', fail=True)
        assert not (root/"blocked").exists()
        captured=cli("run-code",r"""async page=>{
            const frames=[]
            const layers=()=>page.evaluate(()=>document.documentElement.childElementCount)
            const base=await layers()
            const cast=await page.screencast.start({size:{width:320,height:180},fps:15,onFrame:async f=>{
                if(!frames.length)await page.title()
                frames.push([f.data[0],f.data[1],f.timestamp>1000000000000,f.viewportWidth,f.viewportHeight])
            }})
            const overlay=await page.screencast.showOverlay('<div style="color:red">caption</div><script>window.bad=1</script>')
            const added=await layers()
            await page.screencast.hideOverlays()
            const hidden=await page.evaluate(()=>getComputedStyle(document.documentElement.lastElementChild).visibility)
            await page.screencast.showOverlays()
            const visible=await page.evaluate(()=>getComputedStyle(document.documentElement.lastElementChild).visibility)
            await page.screencast.showChapter("Test",{duration:240})
            await overlay.dispose()
            const marker=await page.screencast.showActions({cursor:"pointer",duration:200})
            await page.locator("button").click()
            await marker.dispose()
            await page.waitForTimeout(300)
            await cast.dispose()
            return [frames.length,frames[0],added-base,hidden,visible,(await layers())-base,await page.evaluate(()=>window.bad===undefined)]
        }""")["result"]
        assert captured[0]>=2 and captured[1:]==[[255,216,True,877,533],1,"hidden","visible",0,True],captured
        cli("run-code", """async page=>{
            await page.screencast.start({onFrame:()=>{}})
            await page.screencast.showOverlay("<b>Temporary</b>")
            throw new Error("stop")
        }""",fail=True)
        cli("video-stop",fail=True)
        assert cli("eval","document.documentElement.childElementCount")["result"]==2
        print("Screencast frames, reentrant calls, animation, overlays and interruption passed.")
        moved=cli("run-code",r"""async page=>{
            const marker=await page.screencast.showActions({cursor:"pointer"})
            await page.evaluate(()=>{
                window.n=0
                const button=document.querySelector("button")
                const twin=button.cloneNode(true)
                twin.id="second"
                button.id="first"
                button.after(twin)
                document.addEventListener("click",()=>window.n++)
                const observer=new MutationObserver(()=>{
                    if(document.documentElement.childElementCount>2){
                        observer.disconnect()
                        button.before(twin)
                    }
                })
                observer.observe(document.documentElement,{childList:true})
            })
            let rejected=false
            try{await page.locator("#first").click()}catch(e){rejected=e.message.includes("target moved")}
            await marker.dispose()
            return [rejected,await page.evaluate(()=>window.n)]
        }""")["result"]
        assert moved==[True,0],moved
        cli("goto","/first")
        simple = cli("""await expect(page).toHaveTitle("Local only")
            const buttons = await page.getByRole("button").allTextContents()
            return [buttons, await page.evaluate(()=>window.first[0])]""", entry="run")
        assert simple["result"] == [["Submit"], 877], simple
        cli('return await tools.browser({action:"upload",files:["unapproved"]})', entry="run", fail=True)
        cli('return await tools.browser({action:"open",session:"forbidden",executable:"x"})', entry="run", fail=True)
        cli("run-code", """async page=>{
            await page.evaluate(()=>{window.up=false;window.addEventListener("keyup",()=>window.up=true)})
            await page.keyboard.down("Shift")
            throw new Error("interrupt")
        }""", fail=True)
        assert cli("wait-for-function", "()=>window.up", "--timeout=1500")["result"]
        first = cli("tab-new", "/first", "--isolated-context=transfers")["tab"]
        assert first != a["tab"]
        for endpoint in ["/bytes", "/stream"]:
            cli("eval", f"""(()=>{{const link=document.createElement('a');
               link.href='{endpoint}';link.download='duplicate.bin';link.click()}})()""")
            for _ in range(40):
                matches = [d for d in cli("downloads")["result"] if d["url"].endswith(endpoint)]
                if matches:
                    break
                time.sleep(.05)
            assert len(matches) == 1, matches
            item = matches[0]["id"]
            cli("download", item, "--tab="+a["tab"], fail=True)
            if endpoint == "/stream":
                cli("download-cancel", item)
                assert cli("download", item, "--timeout=4000")["result"]["state"] == "canceled"
            else:
                path=Path(cli("download-path",item)["result"])
                assert path.name==item and path.read_bytes()==bytes(range(256))
                chunk=cli("download-read",item,"--offset=122","--length=20")["result"]
                assert not chunk["end"] and base64.b64decode(chunk["base64"])==bytes(range(122,142))
                cli("download-read",item,"--offset=257",fail=True)
                cli("download-save", item, "copy.bin")
                assert (root / "copy.bin").read_bytes() == bytes(range(256))
        cli("context-close", "transfers")
        cli("tab-select", a["tab"])
        assert cli("downloads")["result"] == []
        print("Private download, byte copy, tab isolation and cancellation passed.")
        cli("requests", "--clear")
        cli("console", "--clear")
        cli("eval", "console.warn('test', 43)")
        assert any(e["text"] == "test 43" for e in cli("console", "warning")["result"])
        cli("route", "**/headers", "--header=X-Live: yes", "--remove-header=x-discard", "--allow-origin=*")
        result = cli("eval", """fetch('/headers',{headers:{'X-Discard':'no'}}).then(async r=>[await r.json(),r.headers.get("access-control-allow-origin")])""")["result"]
        headers = {k.lower(): v for k, v in result[0].items()}
        assert headers["x-live"] == "yes" and "x-discard" not in headers and result[1] == "*", result
        cli("route", "**/mock", "--status=206", "--body=synthetic", "--times=1")
        result = cli("eval", "fetch('/mock').then(async r=>[r.status,await r.text()])")["result"]
        assert result == [206, "synthetic"], result
        assert "/mock" not in Page.visits
        assert cli("eval", "fetch('/mock').then(r=>r.status)")["result"] == 200
        assert cli("route-list")["result"][1]["hits"] == 1
        cli("route", "**/down", "--abort=timedout")
        assert cli("eval", "fetch('/down').then(()=>false,()=>true)")["result"]
        cli("unroute")
        assert cli("route-list")["result"] == []
        cli("har-start")
        cli("eval", """fetch('/echo',{method:'POST',body:'{"value":7}'}).then(r=>r.json())""")
        rows = cli("requests", "--filter=/echo$")["result"]
        assert len(rows) == 1 and rows[0]["status"] == 201, rows
        ix = str(rows[0]["index"])
        assert cli("request-body", ix)["result"] == '{"value":7}'
        assert cli("response-body", ix)["result"] == '{"value":7}'
        assert cli("request", ix)["result"]["method"] == "POST"
        cli("eval", "fetch('/redirect').then(r=>r.json())")
        redirected = cli("requests", "--filter=/redirect$")["result"][0]
        assert cli("request", str(redirected["index"]))["result"]["redirectedTo"] > redirected["index"]
        cli("eval", "fetch('/bytes').then(r=>r.arrayBuffer()).then(b=>b.byteLength)")
        binary = cli("requests", "--filter=/bytes$")["result"][0]
        cli("response-body", str(binary["index"]), "--filename=sample.bin")
        assert (root / "sample.bin").read_bytes() == bytes(range(256))
        cli("har-stop", "traffic.har")
        archive = json.loads((root / "traffic.har").read_text(encoding="utf-8"))
        assert archive["log"]["version"] == "1.2" and len(archive["log"]["entries"]) >= 4
        cli("route-from-har", "traffic.har")
        before = Page.visits.count("/bytes")
        assert cli("eval", "fetch('/bytes').then(r=>r.arrayBuffer()).then(b=>b.byteLength)")["result"] == 256
        assert Page.visits.count("/bytes") == before
        assert cli("eval", """fetch('/echo',{method:'POST',body:'{"value":7}'}).then(r=>r.json())""")["result"]["value"] == 7
        assert cli("eval", "fetch('/missing').then(()=>false,()=>true)")["result"]
        cli("unroute")
        cli("tab-new", "/elsewhere")
        cli("request", ix, fail=True)
        cli("tab-close")
        cli("tab-select", a["tab"])
        cli("requests", "--clear")
        cli("request", ix, fail=True)
        cli("localstorage-set", "token", "alpha")
        cli("cookie-set", "id", "alpha")
        b = cli(*open_args, owner="beta")
        assert a["browserId"] != b["browserId"] and a["controller"] != b["controller"]
        assert cli("--controller", "beta", "info")["browserId"] == b["browserId"]
        assert cli("--browser-controller", "alpha", "--browser-id", a["browserId"],
                   'return await page.title()', entry="run", owner="beta")["result"] == "Local only"
        cli("--browser-controller", "alpha", "--browser-id", b["browserId"],
            'return await page.title()', entry="run", fail=True)
        cli("--controller", "gamma", "title", fail=True)
        assert len(cli("list")["sessions"]) == 1
        assert len(cli("list", "--all")["sessions"]) == 2
        assert cli("cookie-list", owner="beta")["result"] == []
        assert cli("localstorage-get", "token", owner="beta")["result"] is None
        cli("eval", "1", "--browser-id=" + a["browserId"], owner="beta", fail=True)
        cli("title", "--tab=" + a["tab"], owner="beta", fail=True)
        code="""async page=>{
            await page.evaluate(()=>window.step=1)
            await page.pause()
            await page.evaluate(()=>window.step+=2)
            await page.evaluate(()=>window.step+=4)
            return await page.evaluate(()=>window.step)
        }"""
        (root/"steps.js").write_text(code,encoding="utf-8")
        def paused(stop):
            for i in range(120):
                status=cli("debug-status")["result"]
                if status["paused"]:
                    assert status["file"]=="steps.js" and status["tab"]==a["tab"],status
                    assert status["line"]==stop,status
                    return status["pauseId"]
                if process.poll() is not None:
                    raise AssertionError(process.communicate())
                time.sleep(.025)
            raise AssertionError(status)
        try:
            process=start("run-code","--filename=steps.js")
            token=paused(3)
            assert cli("eval","window.step")["result"]==1
            cli("resume","--pause-id=wrong",fail=True)
            cli("resume","--pause-id="+token,owner="beta",fail=True)
            assert not cli("debug-status",owner="beta")["result"]["paused"]
            assert cli("list")["sessions"][0]["debug"]["pauseId"]==token
            other=next(x for x in cli("list","--all",owner="beta")["sessions"] if not x["owned"])
            assert other["debug"]=={"paused":True}
            cli("step-over","--pause-id="+token)
            paused(4)
            cli("resume","--pause-id="+token,fail=True)
            assert cli("eval","window.step")["result"]==1
            cli("pause-at","steps.js:6")
            paused(6)
            assert cli("eval","window.step")["result"]==7
            cli("resume")
            result,err=process.communicate(timeout=5)
            assert not err and json.loads(result)["result"]==7
            cli("pause-at","steps.js:2")
            process=start("run-code","--filename=steps.js")
            paused(2)
            assert cli("eval","window.step")["result"]==7
            cli("resume")
            paused(3)
            cli("resume")
            assert json.loads(process.communicate(timeout=5)[0])["result"]==7
            cli("resume",fail=True)
            print("Breakpoints, source locations, single step, pause identity and sibling isolation passed.")
        finally:
            if process.poll() is None:
                start("resume").communicate(timeout=4)
        cli("tab-new", "/sibling")
        assert cli("eval", "window.first")["result"] == [877, "alpha"]
        cli("tab-new", "/isolated", "--isolated-context=second")
        assert cli("eval", "window.first")["result"] == [877, None]
        cli("localstorage-set", "token", "second")
        cli("tab-new", "/again", "--isolated-context=second")
        assert cli("eval", "window.first")["result"] == [877, "second"]
        cli("context-close", "second")
        cli("tab-select", a["tab"])
        cli("sessionstorage-set", "session", "isolated")
        cli("eval", """new Promise((ok,no)=>{
            const open=indexedDB.open('fixture',1)
            open.onupgradeneeded=()=>open.result.createObjectStore('cache').put('stored','k')
            open.onsuccess=()=>{open.result.close();ok(true)}
            open.onerror=()=>no(open.error)
        })""")
        cli("state-save", "sample.json", "--indexed-db", "--session-storage")
        cli("state-save", "sample.json", fail=True)
        wait = start("wait-for-timeout", "1500")
        time.sleep(.25)
        assert cli("title", owner="beta")["result"] == "Local only"
        assert wait.poll() is None
        output, _ = wait.communicate(timeout=5)
        assert json.loads(output)["status"] == "ok"
        cli("close-all", owner="beta")
        assert len(cli("list")["sessions"]) == 1
        cli("close")
        cli(*open_args, "--profile=shared")
        cli("credentials-install", fail=True)
        cli("localstorage-set", "token", "retained")
        cli(*open_args, "--profile=shared", owner="beta", fail=True)
        cli("close")
        cli(*open_args, "--profile=shared")
        assert cli("eval", "window.first")["result"] == [877, "retained"]
        cli("close")
        requests = len(Page.visits)
        cli(*open_args, "--storage-state=sample.json")
        assert "/" not in Page.visits[requests:]
        assert cli("eval", "window.first")["result"] == [877, "alpha"]
        assert cli("sessionstorage-get", "session")["result"] == "isolated"
        assert cli("eval", """new Promise((ok,no)=>{
            const open=indexedDB.open('fixture')
            open.onsuccess=()=>{
                const get=open.result.transaction('cache').objectStore('cache').get('k')
                get.onsuccess=()=>{open.result.close();ok(get.result)}
                get.onerror=()=>no(get.error)
            }
            open.onerror=()=>no(open.error)
        })""")["result"] == "stored"
        cli("localstorage-clear")
        cli("tab-new", "/logged-out")
        assert cli("eval", "window.first")["result"] == [877, None]
        cli("close")
        print("Controller, browser, context, profile and state checks passed.")
    finally:
        for owner in ["alpha", "beta"]:
            cli("close-all", owner=owner)
        # Windows does not allow write access to an image still mapped
        # by the idle service. Wait for that copy to be released, including
        # when shutdown is delayed by another build on the test host.
        if os.name=="nt":
            deadline=time.monotonic()+20
            while True:
                try:
                    with executable.open("r+b"):
                        break
                except PermissionError:
                    if time.monotonic()>=deadline:
                        raise
                    time.sleep(.1)


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Page) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            with tempfile.TemporaryDirectory() as folder:
                check(folder, Path(sys.argv[1]).resolve(), server)
            for engine in ("firefox", "webkit"):
                if os.environ.get("CH_TEST_" + engine.upper()):
                    with tempfile.TemporaryDirectory() as folder:
                        check(folder, Path(sys.argv[1]).resolve(), server, engine)
        finally:
            server.shutdown()
