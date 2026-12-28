"""Run the review dashboard in a separate disposable browser with an empty PATH."""
import base64
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import urlsplit
import uuid
from http.server import ThreadingHTTPServer
from browser import Page


class Review:
    """A viewer is an independent input lease even with the same private link."""

    def __init__(self, link):
        self.link = link
        self.url = urlsplit(link)
        assert self.url.hostname == "127.0.0.1" and len(self.url.fragment) == 32
        self.viewer = str(uuid.uuid4())

    def call(self, action, status=200, headers=None, **fields):
        allowed = {"Content-Type": "application/json",
                   "Authorization": "Bearer " + self.url.fragment,
                   "Origin": "http://" + self.url.netloc}
        allowed.update(headers or {})
        client = HTTPConnection("127.0.0.1", self.url.port, timeout=10)
        try:
            body = json.dumps(dict(action=action, viewer=self.viewer, **fields))
            client.request("POST", "/review", body, allowed)
            reply = client.getresponse()
            data = reply.read()
            assert reply.status == status, (action, reply.status, data[:250])
            assert "no-store" in reply.headers["cache-control"]
            assert "frame-ancestors 'none'" in reply.headers["Content-Security-Policy"]
            return json.loads(data) if status == 200 else None
        finally:
            client.close()

    def closed(self):
        for _ in range(30):
            try:
                self.call("list")
            except OSError:
                return
            time.sleep(.05)
        raise AssertionError("review link still working")


def check(binary, root, origin):
    env = dict(os.environ, PATH="", CYBERHAND_HOME=str(root))
    (root/"browser.json").write_text(json.dumps({
        "presets":{"reader":{"executable":os.environ["CH_TEST_BROWSER"],
                  "contextOptions":{"viewport":{"width":860,"height":580}}}}
    }))

    def start(*args, owner="editor"):
        return subprocess.Popen([binary,"browser","--controller",owner,*args],
                                cwd=root,env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE)

    def result(proc, fail=False):
        out,err=proc.communicate(timeout=30)
        assert out and not err,(proc.args,proc.returncode,err)
        row=json.loads(out)
        assert (row["status"]=="error")==fail==(proc.returncode!=0),(proc.args,str(row)[:400])
        return row

    def cli(*args, fail=False, **options):
        return result(start(*args,**options),fail)

    def ui(*args):
        return cli(*args, owner="viewer")["result"]

    def wait(expression):
        for _ in range(75):
            if ui("eval",expression):
                return
            time.sleep(.07)
        raise AssertionError((expression,ui("eval","document.body.innerText"),ui("page-errors")))

    def input_lease(prefix,view):
        """Observe DOM events while the command channel is occupied."""
        def run(*args):
            return cli(*prefix,*args)["result"]

        run("eval","window.ups=[];onkeyup=e=>ups.push(e.key);window.done=false")
        first=start(*prefix,"run-code","""async page=>{
            await page.keyboard.down("Shift")
            await page.evaluate(()=>window.holding=true)
            await page.waitForFunction(()=>window.done,undefined,{timeout:15000})
            return await page.evaluate(()=>window.ups)
        }""")
        try:
            until=time.monotonic()+10
            while not run("eval","!!window.holding"):
                assert first.poll() is None and time.monotonic()<until
                time.sleep(.04)
            second=run("run-code","""async page=>{
                let denied=0
                try{await page.keyboard.up("Shift")}catch{denied++}
                try{await page.mouse.down()}catch{denied++}
                return [denied,await page.evaluate(()=>window.ups)]
            }""")
            assert second==[2,[]],second
        finally:
            run("eval","window.done=true")
            assert result(first)["result"]==[]
        assert run("eval","ups")==["Shift"]
        run("keydown","Control")
        assert run("run-code","async page=>await page.title()")=="Local only"
        assert run("eval","ups")==["Shift"]
        run("keyup","ControlLeft")
        assert run("eval","ups")==["Shift","Control"]
        # The matching physical key was released under an alias. A fresh
        # script can now take the tab without a second Control keyup.
        run("run-code",'async page=>await page.keyboard.press("F2")')
        assert run("eval","ups")==["Shift","Control","F2"]

        # Wait for the page itself to observe the first down. A fixed
        # sleep can take control before a slow test machine starts input.
        for event,command in [
            ("keydown",["press","Shift","--delay=8000"]),
            ("mousedown",["run-code",'''async page=>{
                await page.locator("button").dblclick({delay:8000})
            }''']),
        ]:
            marker="/pressed-"+uuid.uuid4().hex
            run("eval",f"""window.ups=[];window.presses=0;
                window.addEventListener("keydown",e=>{{if(e.key==="F2")window.humanAlt=e.altKey}})
                window.on{event}=e=>{{if(!e.key || e.key==="Shift"){{presses++;fetch("{marker}")}}}};true""")
            task=start(*prefix,*command)
            until=time.monotonic()+6
            while marker not in Page.visits:
                assert task.poll() is None and time.monotonic()<until,(command,task.poll())
                time.sleep(.01)
            before=time.monotonic()
            view("take",409,document="stale")
            assert task.poll() is None
            assert view("take")["controlled"]
            view("keydown",key="Alt")
            result(task,fail=True)
            assert time.monotonic()-before<4
            view("press",key="F2")
            view("release")
            # Script cleanup must not lift the human's key. Each press
            # is balanced once, even if a continuation is already queued.
            expected=["Shift","F2","Alt"] if event=="keydown" else ["F2","Alt"]
            observed=run("eval",f"window.on{event}=null;[presses,ups,humanAlt]")
            assert observed==[1,expected,True],(prefix,event,observed)
        print("Run input ownership and live interruption passed for",prefix or "native.")

    def annotation(*options,session=None):
        selection=["-s",session] if session else []
        proc=start(*selection,"show","--annotate","--no-open",*options)
        url=proc.stderr.readline().decode().strip()
        assert url,proc.stdout.read()
        return proc,Review(url)

    try:
        launch=["open",origin+"/main","--preset=reader"]
        main=cli(*launch)
        peer=cli(*launch,owner="other")
        cli("-s","parallel",*launch)
        cli("show","--host=0.0.0.0","--no-open",fail=True)
        cli("show","--browser-id="+peer["browserId"],"--no-open",fail=True)
        front=cli("show","--no-open")["result"]
        review=Review(front["url"])
        for headers in [{"Host":"untrusted.invalid"},{"Origin":origin},{"Authorization":"Bearer bad"},
                        {"Content-Type":"text/plain"}]:
            review.call("list",403,headers=headers)
        sessions=review.call("list")["sessions"]
        assert {s["session"] for s in sessions}=={"default","parallel"}
        assert all(s["browserId"]!=peer["browserId"] for s in sessions)
        assert cli("show","--kill",owner="other")["result"]["stopped"]==0
        tab={"session":"default","browserId":main["browserId"],"tab":main["tab"]}
        def live(action,status=200,**options):
            return review.call(action,status,**{**tab,**options})

        live("frame",409,browserId=peer["browserId"])
        live("frame",409,tab=peer["tab"])
        frame=live("frame")
        assert base64.b64decode(frame["base64"]).startswith(b"\xff\xd8")
        tab["document"]=frame["document"]
        live("press",409,key="x")
        cli("bind","Review","--port=0")
        assert cli("server-status")["result"]["bound"]
        live("take")
        assert not cli("server-status")["result"]["bound"]
        cli("bind","No control",fail=True)
        Review(front["url"]).call("take",409,**tab)
        live("eval",409,code="1+1")
        live("goto",409,url="javascript:alert(1)")
        cli("eval","1",fail=True)
        cli("run-code","async page=>await browser.close()",fail=True)
        assert cli("eval","1",owner="other")["result"]==1
        assert cli("-s","parallel","eval","2")["result"]==2
        live("mousedown",x=30,y=16,button="left")
        live("mouseup",x=30,y=16,button="left")
        live("press",key="a")
        live("insert",text="bc")
        live("release")
        assert cli("eval","document.querySelector('input').value")["result"]=="abc"
        cli("goto",origin+"/changed")
        live("take",409)
        tab["document"]=live("frame")["document"]
        print("Only the selected controller, browser, document and viewer can send input.")

        input_lease([],live)

        # A remote session must enforce the same lease and document
        # identity, while a sibling client can keep using its own page.
        endpoint=cli("-s","server","launch-server","--preset=reader")["result"]["endpoint"]
        def remote(*args,fail=False):
            return cli("-s","relay",*args,fail=fail)
        guest=remote("connect",endpoint)
        remote("context-new","demo")
        current=remote("tab-new",origin+"/remote","--isolated-context=demo")
        target={"session":"relay","browserId":guest["browserId"],"tab":current["tab"]}
        def inspect(action,status=200,**options):
            return review.call(action,status,**{**target,**options})
        image=inspect("frame")
        assert base64.b64decode(image["base64"]).startswith(b"\xff\xd8")
        target["document"]=image["document"]
        input_lease(["-s","relay"],inspect)
        remote("eval","window.keys=[];onkeyup=e=>keys.push(e.key);true")
        inspect("take")
        inspect("mousedown",x=30,y=16,button="left")
        inspect("mouseup",x=30,y=16,button="left")
        inspect("insert",text="remote")
        inspect("keydown",key="Shift")
        remote("title",fail=True)
        assert cli("title")["result"]=="Local only"
        inspect("release")
        assert remote("eval","[document.querySelector('input').value,keys]")["result"]==["remote",["Shift"]]
        remote("goto",origin+"/next")
        inspect("take",409)
        proc,frozen=annotation("--filename=remote.png",session="relay")
        assert frozen.call("list")["tab"]==current["tab"]
        frozen.call("submit",annotations=[],notes="remote")
        feedback=result(proc)["result"]
        assert any(n.get("name")=="Message" for n in feedback["snapshot"]["nodes"])
        remote("close")
        cli("-s","server","server-close")
        print("Remote review, input release, navigation revocation and frozen annotations passed.")

        script=start("run-code","async page=>{await page.pause();return await page.title()}")
        for _ in range(100):
            dbg=cli("debug-status")["result"]
            if dbg["paused"]:
                break
            time.sleep(.02)
        assert dbg["paused"]
        live("take")
        assert cli("debug-status")["result"]["manual"]
        live("resume",409,pauseId=dbg["pauseId"])
        cli("resume","--pause-id="+dbg["pauseId"],fail=True)
        live("release")
        assert not cli("debug-status")["result"].get("manual")
        live("resume",409,pauseId="old")
        live("step-over",pauseId=dbg["pauseId"])
        for _ in range(100):
            dbg=cli("debug-status")["result"]
            if dbg["paused"]:
                break
            time.sleep(.02)
        live("resume",pauseId=dbg["pauseId"])
        assert result(script)["result"]=="Local only"
        print("Paused code stepped and resumed from the private dashboard.")

        cli("eval",r"""document.title='<img id="page-injection" src=x onerror="alert(1)">';true""")
        cli("open",front["url"],"--preset=reader",owner="viewer")
        wait("document.querySelectorAll('.card img').length===2 && [...document.querySelectorAll('.card img')].every(i=>i.naturalWidth>0)")
        assert not ui("eval","!!document.getElementById('page-injection')")
        ui("click",".card:first-child")
        wait("document.getElementById('screen').naturalWidth>0")
        # Send real input to the scaled image. The page lives in a
        # different browser and cannot be reached through the UI DOM.
        x,y=ui("eval","(()=>{const img=document.getElementById('screen'),r=img.getBoundingClientRect();return [Math.round(r.x+30*r.width/img.naturalWidth),Math.round(r.y+16*r.height/img.naturalHeight)]})()")
        ui("mousemove",str(x),str(y))
        ui("mousedown")
        ui("mouseup")
        wait("document.getElementById('screen').classList.contains('active')")
        ui("press","x")
        wait("queue.then(()=>true)")
        ui("press","Escape")
        wait("!document.getElementById('screen').classList.contains('active')")
        assert cli("eval","document.querySelector('input').value")["result"]=="x"
        ui("click","#control")
        wait("document.getElementById('screen').classList.contains('active')")
        ui("press","Escape")
        wait("!document.getElementById('screen').classList.contains('active')")
        wait("document.querySelectorAll('[data-tab]').length===1")
        cli("tab-new",origin+"/second")
        wait("document.querySelectorAll('[data-tab]').length===2")
        ui("click","[data-tab]:last-child")
        wait("document.getElementById('address').value.endsWith('/second')")
        ui("click","#home")
        cli("tab-close")
        cli("tab-select",main["tab"])
        print("Dashboard loaded real previews, switched tabs and released keyboard control.")

        proc,frozen=annotation("--filename=feedback.png")
        before=frozen.call("list")
        assert before["browserId"]==main["browserId"] and before["tab"]==main["tab"]
        frozen.call("take",409,**tab)
        frozen.call("submit",409,annotations=[dict(type="image",points=[[1,1]])])
        frozen.call("submit",409,annotations=[dict(type="rect",points=[[0,0],[10000,10000]])])
        cli("goto",origin+"/later")
        assert frozen.call("list")["base64"]==before["base64"]
        ui("goto",frozen.link)
        wait("!document.getElementById('annotate').hidden")
        x,y=ui("eval","(()=>{const r=document.getElementById('drawing').getBoundingClientRect();return [Math.round(r.x)+15,Math.round(r.y)+15]})()")
        ui("mousemove",str(x),str(y))
        ui("mousedown")
        ui("mousemove",str(x+95),str(y+60))
        ui("mouseup")
        wait("!document.getElementById('undo').disabled")
        ui("click","#undo")
        ui("click","#redo")
        ui("fill","#notes","Make this larger")
        ui("click","#submit")
        response=result(proc)
        frozen.closed()
        feedback=response["result"]
        assert feedback["notes"]=="Make this larger" and len(feedback["annotations"])==1
        assert feedback["annotations"][0]["type"]=="rect" and feedback["mime"]=="image/png"
        assert any(n.get("name")=="Message" for n in feedback["snapshot"]["nodes"])
        assert response["url"]==origin+"/changed"
        assert (root/"feedback.png").read_bytes()!=base64.b64decode(before["base64"])
        print("Froze a page, drew on canvas, undid, redid and submitted the original ARIA tree with a new PNG.")

        proc,cancel=annotation()
        cancel.call("cancel")
        result(proc,fail=True)
        cancel.closed()
        proc,expired=annotation("--timeout=280")
        result(proc,fail=True)
        expired.closed()
        proc,retired=annotation()
        pinned=Review(cli("-s","default","show","--no-open")["result"]["url"])
        cli("close")
        replacement=cli(*launch)
        assert replacement["browserId"]!=main["browserId"]
        assert pinned.call("list")["sessions"]==[]
        live("take",409)
        retired.call("submit",409,annotations=[])
        retired.call("cancel")
        result(proc,fail=True)
        assert cli("show","--kill","--review-id="+front["reviewId"])["result"]["stopped"]==1
        review.closed()
        assert cli("show","--kill")["result"]["stopped"]==1
        pinned.closed()
        assert cli("title")["result"]=="Local only"
        assert cli("title",owner="other")["result"]=="Local only"
        # A foreground listener is tied to its client. Stopping the
        # dashboard releases held input without closing its target.
        server=start("show","--port=0")
        linked=Review(server.stderr.readline().decode().strip())
        tab.update(browserId=replacement["browserId"],tab=replacement["tab"])
        tab["document"]=linked.call("frame",**tab)["document"]
        linked.call("take",**tab)
        linked.call("keydown",key="Shift",**tab)
        assert cli("show","--kill")["result"]["stopped"]==1
        result(server)
        linked.closed()
        cli("press","a","--target=input")
        assert cli("eval","document.querySelector('input').value")["result"]=="a"
        print("Cancellation, timeout, same-name replacement and owner-scoped dashboard shutdown passed.")
    finally:
        for owner in ("editor","viewer","other"):
            cli("show","--kill",owner=owner)
            cli("close-all",owner=owner)


if __name__=="__main__":
    with ThreadingHTTPServer(("127.0.0.1",0),Page) as http, tempfile.TemporaryDirectory() as folder:
        threading.Thread(target=http.serve_forever,daemon=True).start()
        try:
            check(Path(sys.argv[1]).resolve(),Path(folder),"http://127.0.0.1:"+str(http.server_port))
        finally:
            http.shutdown()
