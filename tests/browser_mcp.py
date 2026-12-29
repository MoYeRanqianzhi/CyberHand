"""Check browser MCP with a private runtime, empty PATH and local HTTP server."""
import base64
import http.client
from urllib.parse import urlsplit
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import zipfile
from http.server import ThreadingHTTPServer
from browser import Page
from browser_review import Review


def mcp_environment(root, registry):
    # A developer's regular MCP settings must not connect the test to
    # an external browser or reuse an existing profile or output path.
    clean={k:v for k,v in os.environ.items() if not k.startswith("PLAYWRIGHT_MCP_")}
    return dict(clean,PATH="",CYBERHAND_HOME=str(root),PWTEST_SERVER_REGISTRY=str(root/registry))


def check_streamed_roots(connection,server,token,root):
    """The tool and roots response use different HTTP connections."""
    folder=root/"workspace"/"request"
    folder.mkdir()
    headers={"Content-Type":"application/json","Mcp-Session-Id":token,
             "Accept":"application/json, text/event-stream"}
    connection.request("POST",server.path,json.dumps({
        "id":5,"jsonrpc":"2.0","method":"tools/call","params":{"name":"browser_evaluate",
            "arguments":{"function":"()=>42","filename":"answer.txt"},"_meta":{"threadId":"same"}}}),headers)
    reply=connection.getresponse()
    assert reply.getheader("Content-Type")=="text/event-stream"
    def event():
        assert reply.readline().strip()==b"event: message"
        body=json.loads(reply.readline().removeprefix(b"data: "))
        assert not reply.readline().strip()
        return body
    request=event()
    assert request["method"]=="roots/list"
    other=http.client.HTTPConnection(server.hostname,server.port,timeout=8)
    try:
        other.request("POST",server.path,json.dumps({"jsonrpc":"2.0","id":request["id"],
            "result":{"roots":[{"uri":folder.as_uri()}]}}),headers)
        ack=other.getresponse()
        assert ack.status==202
        ack.read()
    finally:
        other.close()
    result=event()
    assert result["id"]==5 and not result["result"]["isError"],result
    assert (folder/"answer.txt").read_text().strip()=="42"
    assert not reply.read()


def check_shared_http(connection,server,post,first,root,origin):
    """Two HTTP clients share pages, while their selections stay independent."""
    def join():
        status,token,_=post("127.0.0.1")
        assert status==200
        assert post("127.0.0.1",session=token,ready=True)[0]==202
        return token
    def tool(token,name,fail=False,**args):
        connection.request("POST",server.path,json.dumps({
            "id":8,"jsonrpc":"2.0","method":"tools/call","params":{
                "name":"browser_"+name,"arguments":args,"_meta":{"threadId":"same"}}}),
            {"Content-Type":"application/json","Mcp-Session-Id":token})
        reply=connection.getresponse()
        result=json.loads(reply.read())["result"]
        assert result["isError"]==fail,(name,str(result)[:400])
        if not fail:
            return json.loads(result["content"][0]["text"])
    def leave(token):
        connection.request("DELETE",server.path,headers={"Mcp-Session-Id":token})
        reply=connection.getresponse()
        assert reply.status==204
        reply.read()
    second=join()
    primary=tool(first,"navigate",url=origin+"/shared")
    tool(first,"evaluate",function="()=>localStorage.setItem('demo','both')")
    other=tool(second,"evaluate",function="()=>[location.pathname,localStorage.demo]")
    assert other["shared"] and other["result"]==["/shared","both"]
    assert other["browserId"]==primary["browserId"] and other["controller"]!=primary["controller"]
    added=tool(second,"tabs",action="new",url=origin+"/second")
    assert tool(first,"evaluate",function="()=>location.pathname")["result"]=="/shared"
    assert tool(first,"run",code="return await page.evaluate(()=>location.pathname)")["result"]=="/shared"
    for peer,selected in [(first,primary["tab"]),(second,added["tab"])]:
        listing=tool(peer,"tabs",action="list")["result"]
        assert len(listing["tabs"])==2 and listing["selected"]==selected,listing
    private=tool(first,"navigate",session="private",url=origin+"/private")
    assert private["browserId"]!=primary["browserId"]
    assert all(s["session"]!="private" for s in tool(second,"sessions")["sessions"])
    tool(first,"close",session="private")
    tool(first,"close",fail=True)
    tool(first,"run",code="await browser.close()",fail=True)
    tool(second,"tabs",action="close",tab=primary["tab"])
    assert tool(first,"tabs",action="list")["result"]["selected"]==""
    tool(first,"evaluate",function="()=>document.title='unexpected'",fail=True)
    tool(first,"tabs",action="select",tab=added["tab"])
    assert tool(first,"evaluate",function="()=>location.pathname")["result"]=="/second"
    leave(first)
    assert tool(second,"evaluate",function="()=>location.pathname")["result"]=="/second"
    leave(second)
    registry=root/"http-discovery"
    end=time.monotonic()+8
    while any(registry.iterdir()) and time.monotonic()<end:
        time.sleep(.02)
    assert not list(registry.iterdir())
    print("Shared context, per-client selections, private named sessions and last disconnect passed.")


def check_http(binary, root, origin):
    """Host aliases must not relax origin or per-connection checks."""
    config=root/"http.json"
    config.write_text(json.dumps({"server":{"port":0,"host":"127.0.0.1",
        "allowedHosts":["localhost","127.0.0.1","preview.test:8443"]},"capabilities":["core"],
        "sharedBrowserContext":True,"browser":{"bind":True,"launchOptions":{
            "executablePath":os.environ["CH_TEST_BROWSER"]}}}))
    env=mcp_environment(root,"http-discovery")
    with subprocess.Popen([binary,"mcp","--browser","--config",str(config),"--browser-root","workspace"],
                          stdout=subprocess.PIPE,stderr=subprocess.PIPE,env=env,cwd=root) as process:
        server=urlsplit(json.loads(process.stdout.readline())["url"])
        connection=http.client.HTTPConnection(server.hostname,server.port,timeout=8)
        def post(host, origin=None, *, session=None, ready=False, roots=False):
            fields={"Host":host,"Content-Type":"application/json"}
            message=dict(id=1,jsonrpc="2.0",method="initialize",
                         params=dict(protocolVersion="2025-11-25",clientInfo=dict(name="fixture")))
            if roots:
                message["params"]["capabilities"]={"roots":{}}
            if session:
                fields["Mcp-Session-Id"]=session
                if ready:
                    message=dict(jsonrpc="2.0",method="notifications/initialized",params={})
                else:
                    message.update(id=2,method="tools/list",params={})
            if origin:
                fields["Origin"]=origin
            connection.request("POST",server.path,json.dumps(message),fields)
            reply=connection.getresponse()
            return reply.status,reply.getheader("Mcp-Session-Id"),reply.read()
        try:
            assert post("other.test")[0]==403
            assert post("preview.test:8444")[0]==403
            assert post("preview.test:8443","http://other.test")[0]==403
            status,session,_=post("PREVIEW.TEST:8443","http://preview.test:8443",roots=True)
            assert status==200 and session
            assert post("preview.test:8443",session=session,ready=True)[0]==202
            status,_,body=post("preview.test:8443",session=session)
            assert status==200
            names={t["name"] for t in json.loads(body)["result"]["tools"]}
            assert "browser_snapshot" in names and not {"browser_route","screenshot"} & names
            assert post("localhost:"+str(server.port))[0]==200
            check_streamed_roots(connection,server,session,root)
            check_shared_http(connection,server,post,session,root,origin)
        finally:
            connection.close()
            local=http.client.HTTPConnection(server.hostname,server.port,timeout=8)
            local.request("POST",server.path.removesuffix("mcp")+"close")
            assert local.getresponse().status==204
            local.close()
        assert process.wait(timeout=8)==0
    print("MCP HTTP host aliases, origin and capability configuration passed.")


def test_tools(root, call, browser, send):
    """The seed stays live while a peer explores. Only resume may run afterEach."""
    cases = root / "cases"
    cases.mkdir()
    (cases / "playwright.config.ts").write_text("export default {testDir:'.'}")
    (cases / "seed.spec.ts").write_text("""
import {test} from '@playwright/test'
test.afterEach(async ({page})=>console.log("final title",await page.title()))
test('seed',async ({page})=>{
  await page.setContent('<input><button onclick="document.title=99">Add</button>')
})
""")
    (cases / "failure.spec.ts").write_text("""
import {test,expect} from '@playwright/test'
test('fails',async ({page})=>{
  await page.setContent('<button>Inspect</button>')
  expect(1).toBe(2)
})
""")
    bad = next(t for t in call("test_list")["tests"] if t["title"] == "fails")
    call("test_debug", test={"id": bad["testId"], "title": "other"}, fail=True)
    plan = dict(overview="Basic", suites=[dict(name="Add", seedFile="seed.spec.ts",
                tests=[dict(name="click", file="check.spec.ts",
                            steps=[dict(perform="add", expect=["99"])])])])
    assert call("planner_submit_plan", **plan) == plan
    call("planner_save_plan", name="Plan", fileName="../outside.md", fail=True, **plan)
    call("planner_save_plan", name="Plan", fileName="plans/basic.md", **plan)
    assert "99" in (cases / "plans/basic.md").read_text()

    call("generator_setup_page", plan="Add once")
    browser("snapshot", thread="b", fail=True)
    browser("snapshot", session="other", fail=True)
    browser("run_code_unsafe", code="async page=>await page.context().browser().close()", fail=True)
    browser("type", target="input", text="private-value", intent="type")
    browser("click", target="button", intent="increment")
    log = call("generator_read_log")
    assert "private-value" not in str(log) and "Add" in str(log["steps"][-1]["locator"])
    script = "import {test} from '@playwright/test'; test('generated', async ()=>{})"
    for name in ["../bad.spec.ts", "wrong.ts", "seed.spec.ts"]:
        call("generator_write_test", fileName=name, code=script, fail=True)
    call("generator_write_test", fileName="check.spec.ts", code=script)
    # Cancel an outstanding wait before queuing more work in its conversation.
    send("tools/call", {"name": "browser_wait_for", "arguments": {"time": 30},
                        "_meta": {"threadId": "a"}}, 12)
    send("notifications/cancelled", {"requestId": 12})
    report = browser("resume")["report"]
    assert report["expected"] == 1 and "final title" in str(report) and "99" in str(report)
    assert call("test_run", locations=["check.spec.ts"])["expected"] == 1
    stopped = call("test_debug", test={"id": bad["testId"], "title": "fails"})
    assert stopped["status"] == "paused" and stopped["errors"]
    assert "Inspect" in str(browser("snapshot"))
    assert browser("close")["report"]["unexpected"] == 1
    browser("snapshot", fail=True)
    print("Test MCP seed, project boundaries, generation, cancellation and failure inspection passed.")


def check_form(browser, session, attribute="data-testid"):
    """One submission and one mixed form through either transport."""
    def issue(op, **args):
        return browser(op,session=session,**args)
    issue("evaluate", function="""()=>{
        const f=document.createElement('section')
        f.id='delivery'
        f.innerHTML='<input id=street aria-label=Street><input type=checkbox id=same>'+
          '<select id=area><option>A</option><option>B</option></select><input id=qty type=range>'
        f.querySelector('input').setAttribute('ATTRIBUTE','street')
        window.entered=0
        f.onkeydown=e=>{if(e.key==='Enter')window.entered++}
        document.body.append(f)
    }""".replace("ATTRIBUTE",attribute))
    issue("type",target="#street",text="West",submit=True)
    issue("verify_text_visible",text="Submit")
    # A visible match can follow a hidden duplicate or live in a child.
    # Only the requested items have to appear in the selected container.
    issue("evaluate",function="""()=>{
        const panel=document.createElement('section')
        panel.id='zones-panel'
        document.body.append(panel)
        panel.insertAdjacentHTML('beforeend','<div hidden>Inside delivery</div>'+
          '<iframe srcdoc="<button>Inside delivery</button>"></iframe>'+
          '<ul id=zones><li>East</li><li>Central</li><li>West</li></ul>')
    }""")
    issue("verify_text_visible",text="Inside delivery")
    issue("verify_element_visible",role="button",accessibleName="inside")
    issue("verify_list_visible",target="#zones",items=["west","East"])
    issue("evaluate",function="()=>document.getElementById('zones-panel').remove()")
    issue("wait_for",text="Submit",textGone="No such item",time=.001)
    fields=[dict(type="textbox",target="data-testid=street",value="North"),
            dict(type="checkbox",target="#same",value="true"),
            dict(type="combobox",target="#area",value="B"),
            dict(type="slider",target="#qty",value="30")]
    # Malformed trailing input must fail before changing the first field.
    issue("fill_form",fields=[*fields,dict(type="invalid",target="#street",value="bad")],fail=True)
    issue("verify_value",target="#street",type="textbox",value="West")
    receipt=issue("fill_form",fields=fields)
    assert "North" in receipt["code"] and len(receipt["code"].splitlines())==4,receipt
    actual=issue("evaluate",function="""()=>{
        const f=document.querySelector('#delivery')
        const state=[window.entered,...Array.from(f.children,n=>n.type==='checkbox'?n.checked:n.value)]
        f.remove()
        return state
    }""")["result"]
    assert actual==[1,"North",True,"B","30"],actual


def check_registered_client(root, env, title):
    """The official MCP client resolves a title in the isolated test registry."""
    import shutil
    node=shutil.which("node")
    cli=Path(os.environ["CH_TEST_PLAYWRIGHT_CORE"])/"cli.js"
    with subprocess.Popen([node,cli,"mcp","--endpoint",title],env=env,cwd=root,
                          stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE) as peer:
        def call(method,params,number=None):
            row=dict(jsonrpc="2.0",method=method,params=params)
            if number:
                row["id"]=number
            peer.stdin.write(json.dumps(row).encode()+b"\n")
            peer.stdin.flush()
            if number:
                while True:
                    line=peer.stdout.readline()
                    assert line,peer.stderr.read().decode(errors="replace")[-800:]
                    reply=json.loads(line)
                    if reply.get("id")==number:
                        assert "result" in reply,reply
                        return reply["result"]
        call("initialize",dict(protocolVersion="2025-11-25",capabilities={},
                              clientInfo=dict(name="local-check",version="1.0")),1)
        call("notifications/initialized",{})
        result=call("tools/call",dict(name="browser_evaluate",
            arguments={"function":"()=>{document.title='Official visitor';return location.pathname}"}),2)
        assert not result.get("isError") and "/registered" in str(result),str(result)[:720]
        peer.stdin.close()


def exercise(binary, root, origin, *options, testing=False, environment=None):
    env=mcp_environment(root,"discovery")
    if environment:
        env.update({"PLAYWRIGHT_MCP_"+k:v for k,v in environment.items()})
    command = "run-test-mcp-server" if testing else "mcp"
    with subprocess.Popen([binary, command, *options], env=env, cwd=root,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
        def send(method, params, number=None):
            row = dict(jsonrpc="2.0", method=method, params=params)
            if number is not None:
                row["id"] = number
            process.stdin.write(json.dumps(row).encode() + b"\n")
            process.stdin.flush()

        def read(number):
            line = process.stdout.readline()
            assert line, process.stderr.read().decode(errors="replace")[-2000:]
            response = json.loads(line)
            assert response["id"] == number, response
            return response

        def browser(action, /, thread="a", fail=False, **args):
            return call("browser_"+action, thread, fail, **args)

        def call(action, /, thread="a", fail=False, **args):
            send("tools/call", {"name": action, "arguments": args,
                                "_meta": {"threadId": thread}}, 4)
            response = read(4)
            result = response["result"]
            assert result["isError"] == fail, (action, str(result)[:600])
            if fail:
                return
            if result["content"][0]["type"] == "image":
                return base64.b64decode(result["content"][0]["data"], validate=True)
            return json.loads(result["content"][0]["text"])

        send("initialize", dict(clientInfo=dict(name="local-host"),
                                capabilities={"roots":{}} if "client-root" in options else {},
                                protocolVersion="2025-11-25"), 1)
        assert "result" in read(1)
        send("notifications/initialized", {})
        send("tools/list", {}, 2)
        tools = read(2)["result"]["tools"]
        names = {item["name"] for item in tools}
        assert len(names) == len(tools)
        if testing:
            assert {"browser_snapshot", "test_debug", "planner_setup_page"} <= names
            assert not {"screenshot", "browser_open", "browser_bind"} & names
            test_tools(root, call, browser, send)
            return
        assert "test_run" not in names and "generator_write_test" not in names
        if not options:
            assert names == {"screenshot", "list_displays"}
            send("tools/call", dict(name="browser_open", arguments={}), 3)
            assert read(3)["error"]["code"] == -32602
            return
        if environment:
            assert "browser_mouse_click_xy" in names and "browser_route" not in names
            assert "browser_webmcp_list" not in names
            visit=browser("navigate",url=origin+"/configuration")
            assert visit["session"]=="explicit" and visit["codeLanguage"]=="python"
            assert not any("box" in node for node in visit["snapshot"]["nodes"])
            data=browser("evaluate",function="()=>[innerWidth,innerHeight,navigator.userAgent,environmentReady]")
            assert data["result"]==[730,460,"Scoped host",42],data
            browser("close")
            print("MCP file, environment and command line precedence passed.")
            return
        if "groups.json" in options or any(arg.startswith("--caps=") for arg in options):
            assert {"browser_navigate","browser_network_request","browser_run","browser_click"} <= names
            assert not {"browser_cookie_clear","browser_start_tracing","browser_devices"} & names
            for group,member in [("testing","generate_locator"),("vision","mouse_click_xy"),
                                 ("network","route"),("pdf","pdf_save")]:
                expected="groups.json" in options if group in ("network","pdf") else "--caps=vision,testing" in options
                assert ("browser_"+member in names)==expected, (group,names)
            disabled="--no-webmcp" in options or "groups.json" in options
            schema=next(item["inputSchema"] for item in tools if item["name"]=="browser_open")
            assert ("webmcp" in schema["properties"])==("browser_webmcp_call" in names)==(not disabled)
            # Calling by name must honor the same groups as discovery.
            for name in ["cookie_clear","devices"]+(["webmcp_list"] if disabled else []):
                send("tools/call",dict(name="browser_"+name,arguments={}),3)
                assert read(3)["error"]["code"]==-32602
            if disabled:
                browser("navigate",url=origin+"/disabled")
                blocked=browser("run",code="""
                    try{await page.webmcp.tools()}catch(error){return String(error)}
                """)["result"]
                assert "WebMCP disabled" in blocked,blocked
                browser("open",session="another",webmcp=True,fail=True)
                browser("close")
            print("MCP capability groups and host WebMCP controls passed.")
            return
        assert {"browser_navigate", "browser_click", "browser_run_code_unsafe",
                "browser_route", "browser_network_request", "browser_tabs",
                "browser_generate_locator", "browser_webmcp_call", "browser_devices"} <= names
        if "--secrets" in options:
            target="input[aria-label]"
            browser("navigate",url=origin+"/recorder")
            filled=browser("type",target=target,text="DISPLAY",slowly=True)
            assert "process.env['DISPLAY']" in filled["code"] and "Alex Example" not in str(filled)
            assert browser("evaluate",function="""()=> {
                const v=document.querySelector('input[aria-label]').value
                console.warn('entered '+v+'?TICKET=demo-value')
                return {[v]:[v,v.length]}
            }""")["result"]=={"<secret>DISPLAY</secret>":["<secret>DISPLAY</secret>",13]}
            filled=browser("fill_form",fields=[{"type":"textbox","target":target,"value":"ALIAS"}])
            assert "process.env['ALIAS']" in filled["code"] and "Alex Example" not in str(filled)
            assert browser("evaluate",function="()=>document.querySelector('input[aria-label]').value")["result"]=="<secret>ALIAS</secret>"
            # A script receives only its own ordinary arguments.
            assert browser("run",code="return args.label",args={"label":"DISPLAY"})["result"]=="DISPLAY"
            send("tools/call",{"name":"browser_evaluate","arguments":{
                "function":"()=>{throw Error(document.querySelector('input[aria-label]').value)}"},
                "_meta":{"threadId":"a"}},7)
            failure=read(7)["result"]
            assert failure["isError"] and "Alex Example" not in str(failure)
            browser("console_messages",filename="form-console.json")
            saved=(root/"workspace"/"form-console.json").read_text(encoding="utf8")
            assert "<secret>DISPLAY</secret>" in saved and "Alex Example" not in saved
            assert "TICKET=<redacted>" in saved and "demo-value" not in saved
            browser("evaluate",function="()=>fetch('/api-login').then(r=>r.text())")
            idx=browser("network_requests",filter="/api-login$")["result"][-1]["index"]
            for part in ("request","response-headers"):
                data=browser("network_request",index=idx,**({} if part=="request" else {"part":part}))
                assert "<redacted>" in str(data) and "other=two" not in str(data),str(data)[:400]
            browser("network_request",index=idx,part="response-headers",filename="form-headers.json")
            headers=(root/"workspace"/"form-headers.json").read_text(encoding="utf8")
            assert "<redacted>" in headers and "other=two" not in headers
            browser("close")
            log=next((root/"form-output").glob("session-*/session.md")).read_text(encoding="utf8")
            assert "<secret>ALIAS</secret>" in log and "Alex Example" not in log and "demo-value" not in log
            print("MCP local form aliases, code, files, errors and session log masking passed.")
            return
        if "client-root" in options:
            folder=root/"workspace"
            send("tools/call",{"name":"browser_evaluate","arguments":{
                "function":"()=>17","filename":"sample.txt"},"_meta":{"threadId":"a"}},7)
            if "--ignore-roots" not in options:
                query=json.loads(process.stdout.readline())
                assert query["method"]=="roots/list"
                send("ping",{},9)
                assert read(9)["result"]=={}
                folder=folder/"client path"
                response={"jsonrpc":"2.0","id":query["id"],"result":{"roots":[
                    {"uri":root.as_uri()},{"uri":folder.as_uri()}]}}
                process.stdin.write(json.dumps(response).encode()+b"\n")
                process.stdin.flush()
            result=read(7)["result"]
            assert not result["isError"],result
            assert (folder/"sample.txt").read_text().strip()=="17"
            browser("take_screenshot",filename=str(root/"outside.png"),fail=True)
            browser("close")
            print("Scoped MCP client workspace passed.",folder.name)
            return
        if "files.js" in options:
            full="--allow-unrestricted-file-access" in options
            document=(root/"document test.html").as_uri()
            browser("navigate",url=document,fail=not full)
            browser("run",code="await page.goto("+json.dumps(document)+")",fail=not full)
            read_title=browser("run_code_unsafe",filename=str(root/"read.js"),fail=not full)
            if full:
                assert read_title["result"]=="Local document",read_title
            capture=root/"document.png"
            browser("take_screenshot",filename=str(capture),fail=not full)
            assert capture.exists()==full
            if full:
                assert capture.read_bytes().startswith(b"\x89PNG")
                browser("take_screenshot",filename=str(capture),fail=True)
            browser("close")
            print("Local browser document and script file permissions passed.",full)
            return
        if "--init-page" in options or "setup/browser.json" in options or "setup/browser.ini" in options:
            def error(action):
                send("tools/call",{"name":"browser_"+action,"arguments":{},"_meta":{"threadId":"a"}},6)
                reply=read(6)["result"]
                assert reply["isError"],reply
                return reply["content"][0]["text"]
            if "broken.ts" in options:
                assert "failed on purpose" in error("snapshot")
                assert "failed on purpose" in error("take_screenshot")
            elif "setup/browser.json" in options or "setup/browser.ini" in options:
                assert "From relative import" in str(browser("snapshot"))
                browser("navigate",url=origin+"/first")
                assert browser("evaluate",function="()=>[window.early,window.setup]")["result"]==[1,"ready"]
                browser("tabs",action="new",url=origin+"/second")
                assert browser("evaluate",function="()=>window.setup")["result"]=="ready"
            else:
                assert "first screenshot" in error("take_screenshot")
                assert "Hook installed" in str(browser("snapshot"))
                assert browser("take_screenshot").startswith(b"\x89PNG")
                browser("take_screenshot",filename="wrapped.png")
                assert (root/"workspace"/"wrapped.png").read_bytes().startswith(b"\x89PNG")
                browser("navigate",url=origin+"/hook")
                assert browser("evaluate",function="()=>document.title")["result"]=="Served 1"
                browser("navigate",url=origin+"/hook")
                assert browser("evaluate",function="()=>document.title")["result"]=="Served 2"
                browser("tabs",action="new",url=origin+"/hook")
                assert "first screenshot" in error("take_screenshot")
                assert browser("evaluate",function="()=>document.title")["result"]=="Served 1"
            browser("close")
            print("Page hook initialization and per-tab lifetime passed.")
            return
        if "--bind" in options or "invite.json" in options:
            registry=root/"discovery"
            name="local-host" if "--bind" in options else "Local Review"
            first=browser("navigate",url=origin+"/registered")
            assert browser("sessions")["sessions"][0]["binding"]==name
            second=browser("open","b",url=origin+"/own-page")
            assert second["binding"]==name+" (2)" and second["browserId"]!=first["browserId"]
            records=[json.loads(path.read_text(encoding="utf8")) for path in registry.iterdir()]
            assert {r["title"] for r in records}=={name,name+" (2)"}
            for record in records:
                assert record["endpoint"] not in str([first,second,browser("sessions")])
                assert "userDataDir" not in record["browser"] and "executable" not in str(record)
            browser("close","b")
            assert len(list(registry.iterdir()))==1
            browser("unbind",fail=True)
            exercise(binary,root,origin,"--browser","--endpoint",name)
            assert browser("evaluate",function="()=>document.title")["result"]=="Visitor"
            if name=="local-host" and os.environ.get("CH_TEST_PLAYWRIGHT_CORE"):
                check_registered_client(root,env,name)
                assert browser("evaluate",function="()=>document.title")["result"]=="Official visitor"
            browser("close")
            assert not list(registry.iterdir())
            print("MCP private browser registration, titles, clients and retirement passed.")
            return
        if "--endpoint" in options and options[options.index("--endpoint")+1] in ("local-host","Local Review"):
            assert browser("evaluate",function="()=>location.pathname")["result"]=="/registered"
            browser("evaluate",function="()=>document.title='Visitor'")
            browser("close")
            return
        if "remote-publisher" in options:
            # Only the host fixture knows the endpoint. An empty server
            # must give each MCP conversation a separate default context.
            remote=browser("launch_server")["result"]["endpoint"]
            try:
                exercise(binary,root,origin,"--browser","--endpoint",remote,"--isolated")
                (root/"remote.js").write_text("window.fromHost=91")
                (root/"remote.json").write_text(json.dumps({"browser":{
                    "remoteEndpoint":{"endpoint":remote,"timeout":8000,"slowMo":1,
                                      "headers":{"X-Test-Client":"client-only"}},
                    "contextOptions":{"baseURL":origin,"viewport":{"width":611,"height":480}},
                    "initScript":["remote.js"]}}))
                exercise(binary,root,origin,"--browser","--config","remote.json")
            finally:
                browser("server_close")
            browser("open",preset="source",url=origin+"/published")
            try:
                exercise(binary,root,origin,"--browser","--cdp-endpoint","remote-debugging://chromium",
                         "--user-data-dir",str(root/"cdp"),"--cdp-timeout","8000",
                         "--cdp-header","X-Test: header:with:colons","X-Case: second")
                assert browser("evaluate",function="()=>document.title")["result"]=="Still attached"
            finally:
                browser("close")
            print("MCP remote startup, private contexts and debugger detach passed.")
            return
        if "--endpoint" in options or "remote.json" in options:
            configured="remote.json" in options
            first=browser("navigate",url="/first" if configured else origin+"/first")
            assert first["tab"]
            if configured:
                assert browser("evaluate",function="()=>[innerWidth,window.fromHost]")["result"]==[611,91]
            browser("evaluate",function="()=>localStorage.setItem('only','first')")
            second=browser("open","b",url=origin+"/second")
            assert second["transport"]=="playwright" and first["browserId"]!=second["browserId"]
            assert browser("evaluate","b",function="()=>[location.pathname,localStorage.getItem('only')]")["result"]==["/second",None]
            info=browser("sessions")
            assert info["sessions"][0]["transport"]=="playwright" and "client-only" not in str(info)
            browser("close")
            browser("tabs","b",action="new",url=origin+"/third")
            assert browser("evaluate","b",function="()=>location.pathname")["result"]=="/third"
            browser("close","b")
            return
        if "--cdp-endpoint" in options:
            assert browser("evaluate",function="()=>location.pathname")["result"]=="/published"
            assert browser("sessions")["sessions"][0]["attached"]
            browser("evaluate",function="()=>document.title='Still attached'")
            browser("close")
            return
        if "--allowed-origins" in options:
            other=origin.replace("127.0.0.1","localhost")
            first=len(Page.visits)
            browser("navigate",url=origin+"/permitted")
            browser("navigate",url=other+"/not-permitted",fail=True)
            browser("unroute")
            browser("route",pattern="**/rewritten",upstream=other+"/rewritten-denied")
            for url in [other+"/denied",origin+"/rewritten",origin+"/cross-origin-hop"]:
                ok=browser("evaluate",function="()=>fetch("+json.dumps(url)+",{mode:'no-cors'}).then(()=>true,()=>false)")
                assert not ok["result"],ok
            # Both API clients must check the next hop before transmitting
            # it. The server's visit log also catches a CORS-only failure.
            results=browser("run",args={"base":origin,"other":other},code="""
                const independent=await request.newContext()
                const statuses=[]
                for(const client of [independent,page.request]){
                    for(const url of [args.base+'/accepted',args.other+'/denied',args.base+'/cross-origin-hop']){
                        try{statuses.push((await client.get(url)).status())}
                        catch{statuses.push(null)}
                    }
                }
                await independent.dispose()
                return statuses
            """)["result"]
            assert results==[200,None,None]*2,results
            browser("tabs",action="new",isolatedContext="invoice",url=origin+"/invoice")
            assert browser("evaluate",function="()=>fetch("+json.dumps(other+"/denied2")+",{mode:'no-cors'}).then(()=>1,()=>0)")["result"]==0
            visited=Page.visits[first:]
            assert visited.count("/accepted")==2 and visited.count("/cross-origin-hop")==3,visited
            assert not set(visited)&{"/not-permitted","/denied","/denied2","/rewritten-denied","/redirect-denied"},visited
            browser("close")
            print("MCP origin checks, rewritten destinations, HTTP redirects and isolated contexts passed.")
            return
        if "--config" in options and not testing:
            nav=browser("navigate",url=origin+"/first")
            assert nav["session"]=="actual" and "snapshot" not in nav and nav["codeLanguage"]=="python",nav
            config=browser("get_config")["result"]
            assert config["idleTimeout"]==34000 and not config["headed"] and not config["persistent"],config
            assert config["serviceWorkers"]=="block" and "seed-value" not in str(config),config
            state=browser("evaluate",function="""async()=>[window.early,window.seed,innerWidth,
                navigator.userAgent,localStorage.getItem('sample'),
                (await navigator.permissions.query({name:'geolocation'})).state]""")["result"]
            assert state==[1,1,681,"CustomUA/2","seed-value","granted"],state
            assert browser("run",code="return await page.evaluate(()=>window.seed)")["result"]==1
            browser("evaluate",function="()=>localStorage.setItem('sample','changed')")
            browser("tabs",action="new",url=origin+"/next")
            assert browser("evaluate",function="()=>[window.seed,localStorage.getItem('sample')]")["result"]==[1,"changed"]
            # A separate conversation inherits the host files, not the live profile.
            other=browser("navigate","two",url=origin+"/second")
            assert nav["browserId"]!=other["browserId"] and nav["session"]==other["session"]
            assert browser("evaluate","two",function="()=>localStorage.getItem('sample')")["result"]=="seed-value"
            browser("open",session="forged",executablePath="fake.exe",fail=True)
            browser("run",code="return await browser.open({session:'bad',configuration:{executablePath:'fake.exe'}})",fail=True)
            browser("close")
            browser("close","two")
            print("Host launch configuration, initialization and independent browser state passed.")
            return
        if "--codegen" in options:
            language=options[options.index("--codegen")+1]
            nav=browser("navigate",url=origin+"/recorder")
            if language=="none":
                assert "code" not in nav and "codeLanguage" not in nav
                assert "code" not in browser("click", target="button")
                browser("close")
                return
            assert nav["codeLanguage"]==language and origin in nav["code"],nav
            button=next(node["ref"] for node in nav["snapshot"]["nodes"] if node.get("name")=="Submit")
            # The target must be resolved before the page can remove
            # it, and strings containing quotes must remain plain data.
            click=browser("click",target=button)["code"]
            expected={
                "typescript":"await page.getByRole('button', { name: 'Submit' }).click();",
                "python":'page.get_by_role("button", name="Submit").click()',
                "java":'page.getByRole(AriaRole.BUTTON, new Page.GetByRoleOptions().setName("Submit")).click();',
                "csharp":'await page.GetByRole(AriaRole.Button, new() { Name = "Submit" }).ClickAsync();'
            }
            assert click==expected[language],click
            if language=="typescript":
                # Replay the preparation without adding a second click.
                reveal=browser("scroll_into_view",target="button")["code"]
                trial=browser("click",target="button",scroll="none",trial=True,
                              modifiers=[],position={"x":8,"y":8})["code"]
                assert "scrollIntoViewIfNeeded" in reveal and "scroll: 'none'" in trial and "modifiers: []" in trial,trial
                nav["code"]+="\n"+reveal+"\n"+trial
            text="quote: '\\\" ; throw Error('unexpected') //"
            field="input[aria-label]"
            fill=browser("type",target=field,text=text,submit=True)["code"]
            verify=browser("verify_value",target=field,type="textbox",value=text)["code"]
            select=browser("select_option",target="#choice",values=["B"])["code"]
            assert "Enter" in fill and "A B" not in select
            code="\n".join([nav["code"],click,fill,verify,select])
            if language=="typescript":
                replay=browser("run",code=code+"""
                    return await page.evaluate(()=>[window.count,document.querySelector('#choice').value])
                """)
                assert replay["result"]==[1,"B"],replay
            if language=="python":
                compile(code,"<mcp>","exec")
            for op,params in [("type",dict(text="sensitive-sample")),
                              ("verify_value",dict(type="textbox",value="sensitive-sample"))]:
                receipt=browser(op,target="#secret",**params)
                assert "sensitive-sample" not in str(receipt) and "CYBERHAND_INPUT_1" in receipt["code"],receipt
            browser("evaluate",function="()=>document.querySelector('button').onclick=e=>e.target.remove()")
            assert browser("click",target="button")["code"]==click
            browser("close")
            print("MCP code generation passed in",language)
            return
        if "--output-dir" in options:
            base=root/"workspace"
            directory=base/"automatic"
            assert directory.is_dir()
            browser("navigate",url=origin+"/first?ticket=private-example")
            browser("navigate","b",url=origin+"/other")
            def capture(thread="a",**kwargs):
                receipt=browser("take_screenshot",thread,**kwargs)["result"]
                path=Path(receipt["path"])
                assert not path.is_absolute(),receipt
                path=base/path
                assert path.read_bytes().startswith(b"\x89PNG"),path
                return path
            old=capture()
            peer=capture("b")
            named=capture(filename="named.png")
            assert old.parent==peer.parent==directory and named.parent==base
            assert old.is_file()
            fresh=capture()
            assert not old.exists() and fresh.exists() and peer.exists() and named.exists()
            # Quota management must forget a file edited by its recipient.
            fresh.write_bytes(b"changed by the test")
            last=capture()
            assert fresh.read_bytes()==b"changed by the test" and last.exists()
            received=browser("evaluate",function="""()=>{
                const a=document.createElement('a')
                a.href='/bytes';a.download='../host.bin';a.click()
            }""")
            for _ in range(50):
                if received.get("savedDownloads"):
                    break
                time.sleep(.03)
                received=browser("downloads")
            assert len(received.get("savedDownloads",[]))==1,received
            saved=base/received["savedDownloads"][0]["path"]
            assert saved.parent==directory and saved.name.startswith("download-"),saved
            assert saved.read_bytes()[:256]==bytes(range(256))
            assert not (base/"host.bin").exists() and not last.exists()
            assert "savedDownloads" not in browser("downloads")
            assert named.exists() and peer.exists() and fresh.exists()
            logs=[log.read_text(encoding="utf-8") for log in directory.glob("session-*/session.md")]
            assert len(logs)==2 and all("browser_navigate" in log for log in logs),logs
            assert all("private-example" not in log and "codeLanguage" not in log for log in logs)
            assert sum("browser_evaluate" in log for log in logs)==1
            browser("close")
            browser("close","b")
            print("MCP private output receipts, per-owner limits, downloads and logs passed.")
            return
        if "--image-responses" in options:
            mode=options[options.index("--image-responses")+1]
            url=origin+"/first?code=sample-value&keep=ok#ticket=fragment-value"
            nav=browser("navigate",url=url)
            if mode=="only":
                assert any(node.get("box") for node in nav["snapshot"]["nodes"])
            else:
                assert "snapshot" not in nav
                assert "?code=<redacted>&keep=ok#ticket=<redacted>" in str(nav),nav
                assert any(node.get("box") for node in browser("snapshot")["result"]["nodes"])
                assert not any(node.get("box") for node in browser("snapshot",boxes=False)["result"]["nodes"])
                # The original URL is visible to the page. Only outgoing
                # observations, including text saved to a file, are masked.
                data=browser("evaluate",function="""()=> {
                    document.querySelector('button').setAttribute('data-qa','accept')
                    console.info('unrelated-message')
                    console.warn('included-message')
                    return {url:location.href,unchanged:location.search.includes('sample-value')}
                }""")
                assert data["result"]["unchanged"] and "sample-value" not in str(data)
                assert "fragment-value" not in str(data) and "&keep=ok" in str(data)
                log=str(browser("console_messages"))
                assert "included-message" in log and "unrelated-message" not in log,log
                assert "unrelated-message" in str(browser("console_messages",level="info"))
                check_form(browser,"default","data-qa")
                browser("click",target="data-testid=accept")
                assert browser("run",code='return await page.getByTestId("accept").count()')["result"]==1
                before=time.monotonic()
                browser("click",target="#absent",fail=True)
                assert time.monotonic()-before < 4
                browser("network_requests",static=True,filename="observed.json")
                saved=(root/"workspace"/"observed.json").read_text(encoding="utf-8")
                assert "sample-value" not in saved and "code=<redacted>&keep=ok" in saved,saved[:240]
            send("tools/call",{"name":"browser_take_screenshot","arguments":{},
                               "_meta":{"threadId":"a"}},6)
            image=read(6)["result"]
            assert not image["isError"] and len(image["content"])==1,str(image)[:200]
            item=image["content"][0]
            if mode=="only":
                assert item["type"]=="image" and base64.b64decode(item["data"]).startswith(b"\x89PNG")
            else:
                assert item["type"]=="text" and "base64" not in item["text"]
            browser("close")
            print("MCP response settings passed in image mode",mode)
            return
        if "--device" in options or "--mobile" in options:
            assert len(browser("devices")["result"])==207
            device="Pixel 10" if "--mobile" in options else "iPhone 15"
            phone=browser("devices",name=device)["result"]
            browser("devices",name="missing",fail=True)
            assert not browser("sessions")["sessions"]
            browser("navigate",url=origin+"/first")
            expected={"width":390,"height":655} if "--viewport-size" in options else phone["viewport"]
            assert browser("get_config")["result"]["viewport"]==expected
            assert browser("evaluate",function="()=>navigator.userAgent")["result"]==phone["userAgent"]
            browser("open","b",device="unknown",fail=True)
            browser("open","b",device="iPhone 15",mobile=True,fail=True)
            browser("open","b",device="Desktop Firefox",viewport={"width":650,"height":455})
            assert browser("evaluate","b",function="()=>[innerWidth,innerHeight]")["result"]==[650,455]
            assert browser("get_config")["result"]["device"]==device
            browser("close","b")
            browser("close")
            print("Device lookup, MCP defaults and isolated explicit overrides passed.")
            return
        first=browser("run",code="""
            const client=await request.newContext({baseURL:args.origin})
            await client.get("/api-login")
            return (await client.cookies()).length
        """, args={"origin":origin})
        assert first["result"]==2,first
        assert browser("sessions")["sessions"]==[]
        assert {"browser_bind","browser_unbind","browser_launch_server","browser_server_close",
                "browser_server_status","browser_connect","browser_context_new","browser_context_close"} <= names
        isolated=browser("launch_server",session="private")
        endpoint=isolated["result"]["endpoint"]
        assert endpoint.startswith("ws://127.0.0.1:")
        assert endpoint not in json.dumps(browser("sessions"))
        # Only the local fixture can edit the host catalog. The model's
        # connection tool accepts a name and never an arbitrary address.
        browser("connect",session="guest",wsEndpoint=endpoint,fail=True)
        browser("connect",session="guest",preset="testing",fail=True)
        assert len(browser("sessions")["sessions"])==1
        path=root/"browser.json"
        config=json.loads(path.read_text())
        config["presets"]["peer"]={"wsEndpoint":endpoint,"contextOptions":{"baseURL":origin}}
        path.write_text(json.dumps(config))
        link=browser("connect",session="guest",preset="peer")
        assert link["result"]["contexts"]=={} and link["transport"]=="playwright"
        assert endpoint not in json.dumps([link,browser("sessions")])
        browser("context_new",session="guest",name="task",options={"viewport":{"width":711,"height":422}})
        target=browser("tabs",session="guest",action="new",isolatedContext="task",url="/first")
        assert browser("evaluate",session="guest",tab=target["tab"],function="()=>innerWidth")["result"]==711
        check_form(browser,"guest")
        browser("evaluate",session="guest",function="()=>{console.log('ordinary');console.warn('caution')}")
        warnings=browser("console_messages",session="guest",level="warning",clear=True)["result"]
        assert "caution" in str(warnings) and "ordinary" not in str(warnings),warnings
        assert not browser("console_messages",session="guest")["result"]
        browser("context_close","b",session="guest",name="task",fail=True)
        browser("context_close",session="guest",name="task",release=True,fail=True)
        browser("context_close",session="guest",name="task")
        # Matching names refer to different private slots even when two
        # host threads are connected to the exact same browser server.
        browser("connect","b",session="guest",preset="peer")
        def checkout(thread):
            return browser("context_new",thread,session="guest",name="task",reuse=True)["result"]
        first=checkout("a")
        second=checkout("b")
        assert first!=second
        other=browser("tabs","b",session="guest",action="new",isolatedContext="task",url="/first")
        browser("context_close",session="guest",name="task",release=True,reason="next case")
        assert checkout("a") not in (first,second)
        assert browser("evaluate","b",session="guest",tab=other["tab"],function="()=>document.title")["result"]=="Local only"
        browser("close","b",session="guest")
        browser("close",session="guest")
        browser("server_close","b",session="private",fail=True)
        assert browser("server_status",session="private")["result"]["bound"]
        browser("server_close",session="private",browserId=isolated["browserId"])
        browser("open",session="local")
        browser("bind",title="Denied",session="local",fail=True)
        assert browser("bind",title="Private",session="local",isolated=True)["result"]["isolated"]
        browser("unbind",session="local")
        browser("close",session="local")
        browser("run",code='await chromium.launchServer({session:"temporary"})')
        assert browser("sessions")["sessions"]==[]
        # A host can publish an attachment preset without handing its
        # debugger address or private profile path to the model.
        owner=browser("open","origin",preset="source",url=origin+"/first")
        link=browser("attach","peer",preset="shared",noDefaults=True)
        assert link["attached"] and owner["browserId"]!=link["browserId"]
        assert browser("evaluate","peer",function="()=>document.title")["result"]=="Local only"
        browser("attach","bad",preset="missing",fail=True)
        browser("attach","bad",endpointURL=origin,fail=True)
        browser("close","peer")
        assert browser("evaluate","origin",function="()=>document.title")["result"]=="Local only"
        browser("close","origin")
        # A browser directory is a workspace permission. The trace name
        # stays a prefix and cannot move the output to another profile.
        browser("open","trace-test",tracesDir="../outside",fail=True)
        if "--browser-root" in options:
            browser("open","trace-test",url=origin+"/first",artifactsDir="out",tracesDir="traces")
            browser("start_tracing","trace-test",name="../outside",live=True,fail=True)
            capture=browser("start_tracing","trace-test",name="test",live=True,screenshots=False,snapshots=False)["result"]
            where=root/"workspace"/"traces"
            assert (where/capture["trace"]).exists()
            browser("tracing_group","trace-test",name="live group")
            assert b"live group" in (where/capture["trace"]).read_bytes()
            browser("stop_tracing","trace-test",discard=True,filename="unexpected.zip",fail=True)
            browser("stop_tracing","trace-test",discard=True)
            browser("close","trace-test")
            assert (where/"test.trace").exists() and not (root/"workspace"/"out"/"test.trace").exists()
        else:
            browser("open","trace-test",tracesDir="traces",fail=True)
        main = browser("navigate", url=origin+"/main")
        assert main["snapshot"]["nodes"]
        field = next(n["ref"] for n in main["snapshot"]["nodes"] if n.get("name") == "Message")
        yaml=browser("snapshot",format="yaml",target=field)["result"]
        assert yaml=='- textbox "Message"',yaml
        ai=browser("snapshot",format="json",mode="ai",boxes=True,target=field)["result"][0]
        assert ai["box"]["width"]>0 and ai["role"]=="textbox",ai
        assert browser("snapshot",format="yaml",target=ai["ref"])["result"]==yaml
        browser("snapshot",format="yaml",since="unsupported",fail=True)
        browser("snapshot",format="native",mode="ai",fail=True)
        browser("snapshot",format="wrong",fail=True)
        styles = {item["name"]:item["inputSchema"]["properties"]["style"]["type"]
                  for item in tools if "style" in item["inputSchema"]["properties"]}
        assert styles["browser_highlight"] == "string" and styles["browser_video_show_actions"] == "object"
        browser("highlight",target=field,style="outline: 2px solid red")
        browser("hide_highlight",target=field)
        browser("highlight",target=field,style={},fail=True)
        browser("show_recorder",options={"outputFile":"forbidden.js"},fail=True)
        browser("show_recorder",options={"mode":"recording"})
        browser("close_recorder")
        browser("start_recording")
        browser("type", target=field, text="one")
        preview=browser("read_recording")["result"]
        assert '.fill("one")' in preview["code"],preview
        browser("stop_recording",filename="../unsafe.js",fail=True)
        if "--browser-root" in options:
            saved=browser("stop_recording",filename="recorded.js")["result"]
            assert (root/"workspace"/"recorded.js").read_text(encoding="utf-8")==preview["code"]
            assert saved["inputs"]==[]
        else:
            browser("stop_recording",filename="recorded.js",fail=True)
            assert browser("stop_recording")["result"]==preview
        assert browser("run_code_unsafe",code="async (page, inputs)=>inputs.v",args={"v":7})["result"]==7
        assert browser("evaluate", function="()=>document.querySelector('input').value")["result"] == "one"
        second = browser("navigate", "b", url=origin+"/other")
        assert (main["browserId"] != second["browserId"]
                and main["controller"] != second["controller"])
        # Context defaults do not leak to another owner, and a tab
        # override must not change the network policy of its sibling.
        sibling = browser("tabs", action="new", url=origin+"/sibling")
        def online(tab, thread="a"):
            return browser("evaluate",thread,tab=tab,function="()=>navigator.onLine")["result"]
        browser("network_state_set",state="offline")
        assert not online(main["tab"]) and not online(sibling["tab"]) and online(second["tab"],"b")
        browser("network_state_set",state="online")
        browser("network_state_set",state="offline",tab=sibling["tab"])
        assert online(main["tab"]) and not online(sibling["tab"])
        browser("tabs",action="close",tab=sibling["tab"])
        browser("tabs",action="select",tab=main["tab"])
        assert "browser_credentials" in names
        fixture = browser("credentials", operation="create", rpId="localhost")["result"]
        assert "privateKey" not in fixture and fixture["publicKey"] and fixture["signCount"] == 0
        browser("credentials", operation="install")
        assert browser("credentials", "b", operation="get")["result"] == []
        browser("credentials", "b", operation="delete", id=fixture["id"], browserId=main["browserId"], fail=True)
        public = browser("run",code="return await page.context().credentials.get()")["result"]
        assert public == [fixture]
        if "--browser-root" in options:
            browser("storage_state",credentials=True,opfs=True,filename="fixtures.json")
            exported=json.loads((root/"workspace"/"fixtures.json").read_bytes())
            assert exported["credentials"][0]["privateKey"]
            assert browser("run",code="""
                const clone=await browser.newContext({storageState:"fixtures.json"})
                const state=await clone.storageState({credentials:true,path:"again.json"})
                await clone.setStorageState({cookies:[],origins:[]})
                const empty=await clone.credentials.get()
                await clone.setStorageState("again.json")
                const restored=await clone.credentials.get()
                await clone.close()
                return [state.credentials.length,empty.length,restored.length]
            """)["result"]==[1,0,1]
            browser("tabs", action="select", tab=main["tab"])
        else:
            browser("run",code='await request.newContext({storageState:"fixtures.json"})',fail=True)
        browser("run",code='await browser.newContext({storageState:"../outside.json"})',fail=True)
        browser("credentials",operation="delete",id=fixture["id"])
        assert browser("credentials",operation="get")["result"]==[]
        assert "browser_clock" in names
        browser("clock", operation="pauseAt", time="2010-01-01T00:00:00Z")
        browser("clock", operation="pauseAt", time=100, browserId=second["browserId"], fail=True)
        assert browser("clock", "b", operation="status")["result"] is None
        browser("clock", operation="runFor", ticks=50)
        browser("clock", operation="fastForward", ticks="00:10")
        browser("clock", operation="close", fail=True)
        assert browser("evaluate", function="()=>Date.now()")["result"] == 1262304010050
        browser("clock", operation="reset")
        assert {"browser_coverage_start", "browser_coverage_stop"} <= names
        browser("coverage_start", kind="html", fail=True)
        browser("coverage_start", kind="js", reportAnonymousScripts=True)
        browser("coverage_stop", "b", kind="js", fail=True)
        browser("evaluate", function="()=>eval('window.coverageFlag = 19')")
        browser("coverage_stop", kind="js", filename="../outside.json", fail=True)
        if "--browser-root" in options:
            browser("coverage_stop", kind="js", filename="profile.json")
            scripts = json.loads((root / "workspace" / "profile.json").read_bytes())
        else:
            browser("coverage_stop", kind="js", filename="profile.json", fail=True)
            scripts = browser("coverage_stop", kind="js")["result"]
        assert any(s.get("source") == "window.coverageFlag = 19" for s in scripts), scripts
        assert not (root / "outside.json").exists()
        # The link is delivered only to the host on stderr. The tool
        # neither accepts a target web server nor returns the private URL.
        assert "browser_annotate" in names
        browser("annotate",browserId=second["browserId"],fail=True)
        browser("annotate",noOpen=True,fail=True)
        for number in (601,602):
            send("tools/call",{"name":"browser_annotate","arguments":{"timeout":15000},
                               "_meta":{"threadId":"a"}},number)
            panel=Review(process.stderr.readline().decode().strip())
            image=panel.call("list")
            assert image["browserId"]==main["browserId"] and image["annotate"]
            assert browser("evaluate","b",function="()=>location.pathname")["result"]=="/other"
            if number==601:
                send("notifications/cancelled",{"requestId":number})
                assert browser("evaluate",function="()=>location.pathname")["result"]=="/main"
            else:
                panel.call("submit",annotations=[dict(type="arrow",points=[[43,77],[111,128]])],notes="Check here")
                answer=read(number)["result"]
                assert not answer["isError"] and panel.url.fragment not in json.dumps(answer)
                png,caption=answer["content"]
                assert png["type"]=="image" and png["mimeType"]=="image/png" and png["data"]!=image["base64"]
                report=json.loads(caption["text"])["result"]
                assert report["notes"]=="Check here" and report["annotations"][0]["type"]=="arrow"
                assert report["snapshot"]["nodes"] and "base64" not in report
            panel.closed()
        print("Review delivery, annotated image, isolated conversation and cancellation passed.")
        assert browser("run",code='await page.request.get(args.origin+"/api-login");return await page.evaluate(()=>document.cookie)',args={"origin":origin})["result"]=="other=two"
        assert browser("evaluate","b",function="()=>document.cookie")["result"]==""
        browser("run",code="await page.request.clearCookies()")
        current=browser("sessions")["sessions"][0]
        assert current["tabs"]==1 and current["selected"]==main["tab"],current
        browser("click", "b", target=field, fail=True, timeout=300)
        browser("close", "b", browserId=main["browserId"], fail=True)
        browser("har_start",urlFilter="**/bytes",mode="minimal")
        browser("har_stop","b",fail=True)
        browser("evaluate",function="()=>fetch('/bytes').then(r=>r.arrayBuffer()).then(b=>b.byteLength)")
        browser("har_stop",filename="../cross.har",fail=True)
        if "--browser-root" in options:
            browser("har_stop",filename="network.har.zip")
            with zipfile.ZipFile(root/"workspace"/"network.har.zip") as z:
                rows=json.loads(z.read("har.har"))["log"]["entries"]
                assert len(rows)==1 and "timings" not in rows[0],rows
                assert z.read(rows[0]["response"]["content"]["_file"])==bytes(range(256))
            browser("route_from_har",filename="network.har.zip",url="**/bytes")
            hits=Page.visits.count("/bytes")
            assert browser("evaluate",function="()=>fetch('/bytes').then(r=>r.arrayBuffer()).then(b=>b.byteLength)")["result"]==256
            assert Page.visits.count("/bytes")==hits
            browser("unroute")
        else:
            browser("har_stop",filename="network.har.zip",fail=True)
            entries=browser("har_stop")["result"]["log"]["entries"]
            assert len(entries)==1 and entries[0]["request"]["url"].endswith("/bytes")
        browser("start_tracing",title="Thread A")
        browser("stop_tracing","b",fail=True)
        browser("tracing_group",name="Typing")
        browser("evaluate",function="()=>console.log('trace A')")
        browser("evaluate","b",function="()=>console.log('trace B')")
        browser("tracing_group_end")
        browser("stop_tracing",filename="../cross.zip",fail=True)
        if "--browser-root" in options:
            browser("stop_tracing",filename="actions.zip")
            with zipfile.ZipFile(root/"workspace"/"actions.zip") as z:
                trace=z.read("trace.trace")
                assert b"trace A" in trace and b"trace B" not in trace
            result=browser("run",code="""
                const original=browser.page((await browser.info()).selected)
                const ctx=await browser.newContext()
                const t=ctx.tracing
                await t.start({snapshots:{dom:true,aria:true,screen:true},sources:true})
                const group=await t.group("First tab")
                const tab=await ctx.newPage(args.url)
                await group.dispose()
                await tab.close()
                const zip=await t.stopChunk({path:"initial.zip"})
                await t.startChunk({title:"Second"})
                await ctx.newPage(args.url)
                await t.stop({path:"second.zip"})
                await ctx.close()
                await original.bringToFront()
                return zip.mime
            """,args={"url":origin+"/traced"})
            assert result["result"]=="application/zip",result
            with zipfile.ZipFile(root/"workspace"/"initial.zip") as z:
                sources=[name for name in z.namelist() if name.startswith("src/")]
                assert len(sources)==1 and b"tracing" in z.read(sources[0])
                assert b"First tab" in z.read("trace.trace") and b"/traced" in z.read("trace.network")
            result=browser("run",code="""
                const api=await request.newContext({baseURL:args.origin})
                await api.tracing.start({snapshots:true})
                await api.tracing.startHar("independent.har")
                const response=await api.get("/api-traced")
                const zip=await api.tracing.stop({path:"independent.zip"})
                await api.dispose()
                return [response.status(),zip.mime]
            """,args={"origin":origin})
            assert result["result"]==[200,"application/zip"],result
            entries=json.loads((root/"workspace"/"independent.har").read_bytes())["log"]["entries"]
            assert [r["request"]["url"] for r in entries]==[origin+"/api-traced"]
            with zipfile.ZipFile(root/"workspace"/"independent.zip") as z:
                assert b"APIRequestContext" in z.read("trace.trace") and b"/api-traced" in z.read("trace.network")
        else:
            browser("run",code='const api=await request.newContext();await api.tracing.startHar("denied.har")',fail=True)
            assert not (root/"denied.har").exists()
            browser("stop_tracing",filename="actions.zip",fail=True)
            trace=browser("stop_tracing")["result"]
            assert base64.b64decode(trace["base64"]).startswith(b"PK")
        assert browser("run_code_unsafe", code="async page=>page.getByLabel('Message').inputValue()")["result"] == "one"
        browser("run_code_unsafe", code="async page=>require('node:fs')", fail=True)
        browser("start_video",filename="../video.mp4",fail=True)
        browser("start_video",filename="video.mp4",size={"width":320,"height":180},fps=10,
                fail="--browser-root" not in options)
        if "--browser-root" in options:
            browser("stop_video","b",fail=True)
            browser("video_show_actions",cursor="none",style={"title":"font-size: 17px"})
            browser("click",target="button")
            browser("video_hide_actions")
            browser("video_chapter",title="Saved",duration=280)
            saved=browser("stop_video")["result"]
            assert saved["frames"]>=2 and saved["mime"]=="video/mp4"
            assert b"av01" in (root/"workspace"/"video.mp4").read_bytes()
            frames=browser("run",code="""
                let count=0
                await page.route("**/never", route=>route.abort())
                await page.screencast.start({path:"callback.webm",size:{width:192,height:128},onFrame:()=>count++})
                const movie=await page.screencast.stop()
                return [count,movie.mime]
            """)["result"]
            assert frames[0]>0 and frames[1]=="video/webm",frames
            assert b"V_VP9" in (root/"workspace"/"callback.webm").read_bytes()
            browser("run",code='await browser.newContext({recordVideo:{dir:"../outside"}})', fail=True)
            assert not (root/"outside").exists()
            auto=browser("run",code="""
                await page.title()
                const noVideo=page.video()===null
                const ctx=await browser.newContext({recordVideo:{dir:"videos",size:{width:240,height:180},fps:15,showActions:{cursor:"none"}}})
                const p=await ctx.newPage(args.origin+"/first")
                const v=p.video()
                const path=await v.path()
                const opened=p.waitForEvent("popup",{timeout:3000})
                await p.evaluate(()=>{window.open("/popup")})
                const child=await opened
                await child.waitForURL("**/popup",{timeout:3000})
                const childMovie=child.video()
                const childPath=await childMovie.path()
                let frames=0
                await p.screencast.start({onFrame:()=>frames++})
                await p.locator("button").click()
                await p.screencast.stop()
                await p.evaluate(()=>document.body.style.background="blue")
                await p.waitForTimeout(200)
                const saved=v.saveAs("first.webm")
                await p.close()
                const copied=await saved
                await ctx.close()
                const popup=await childMovie.saveAs("child.webm")
                await childMovie.delete()
                await childMovie.delete()
                let gone=false
                try{await childMovie.saveAs("gone.webm")}catch(e){gone=true}
                await page.bringToFront()
                return [noVideo,path,childPath,await v.path(),copied,popup,gone,frames]
            """,args={"origin":origin})["result"]
            assert auto[0] and auto[1]!=auto[2] and auto[1]==auto[3] and auto[6] and auto[7]>0,auto
            assert Path(auto[1]).read_bytes()==(root/"workspace"/"first.webm").read_bytes()
            assert auto[4]["frames"]>0 and auto[5]["frames"]>0 and auto[4]["width"]==240
            assert b"V_VP9" in (root/"workspace"/"child.webm").read_bytes()
            assert not Path(auto[2]).exists() and not (root/"workspace"/"gone.webm").exists()
            assert len(list((root/"workspace"/"videos").glob("*.webm")))==1
            print("Context videos, popup, overlapping frame stream, pending save and isolated delete passed.")
        else:
            browser("run",code='await browser.newContext({recordVideo:{dir:"videos"}})',fail=True)
            browser("start_video",size={"width":192,"height":128})
            browser("video_chapter",title="Temporary",duration=220)
            movie=browser("stop_video")["result"]
            assert b"av01" in base64.b64decode(movie["base64"])
        browser("run", code="return await tools.browser({action:'open',session:'s',executable:'x'})", fail=True)
        browser("run", code="return await tools.browser({action:'upload',files:['../host']})", fail=True)
        browser("route", pattern="**/mcp", status=200, body="local-only")
        assert browser("evaluate", function="()=>fetch('/mcp').then(r=>r.text())")["result"] == "local-only"
        index = browser("network_requests", filter="/mcp$")["result"][0]["index"]
        received = browser("network_request", index=index, part="response-body")["result"]
        assert received == "local-only", received
        # Under load Chromium can send the interception before the
        # Network record. The response body is unavailable from its
        # native cache after a fulfill, even after the page has read it.
        browser("route", pattern="**/mock-batch/*", status=200, body="parallel")
        assert browser("evaluate",function="""()=>Promise.all(Array.from({length:32},(_,i)=>
            fetch('/mock-batch/'+i).then(r=>r.text())))""")["result"]==["parallel"]*32
        batch=browser("network_requests",filter="/mock-batch/")["result"]
        assert len(batch)==32,batch
        assert browser("run",code="""
            const bodies=[]
            for(const index of args.indices) bodies.push(await browser.action("response-body",{index}))
            return bodies
        """,args={"indices":[item["index"] for item in batch]})["result"]==["parallel"]*32
        browser("unroute",pattern="**/mock-batch/*")
        browser("network_request", index=index, part="close-all", fail=True)
        def pause(line):
            for _ in range(80):
                state=browser("debug_status")["result"]
                if state["paused"]:
                    assert state["line"]==line and state["tab"]==main["tab"],state
                    return state["pauseId"]
                time.sleep(.025)
            raise AssertionError(state)
        send("tools/call", {"name":"browser_run","_meta":{"threadId":"a"},"arguments":{
            "code":"""await page.pause()
                await page.evaluate(()=>window.count=1)
                await page.evaluate(()=>window.count+=2)
                return await page.evaluate(()=>window.count)"""}},8)
        first_pause=pause(1)
        browser("resume","b",pauseId=first_pause,fail=True)
        assert not browser("debug_status","b")["result"]["paused"]
        browser("resume",pauseId=first_pause,step=True)
        next_pause=pause(2)
        browser("resume",pauseId=first_pause,fail=True)
        browser("resume",pauseId=next_pause,location="run.js:4")
        browser("resume",pauseId=pause(4))
        assert json.loads(read(8)["result"]["content"][0]["text"])["result"]==3
        send("tools/call", {"name":"browser_run","_meta":{"threadId":"a"},"arguments":{
            "code":"await page.coverage.startCSSCoverage();await page.pause();await page.evaluate(()=>window.count=10)"}},9)
        cancelled=pause(1)
        # Regular calls for one owner queue behind the paused run.
        # Cancel before awaiting this one. The run's CSS tracker must
        # have been retired by the time the queued call is dispatched.
        send("tools/call", {"name":"browser_coverage_stop", "_meta":{"threadId":"a"},
                            "arguments":{"kind":"css"}}, 10)
        send("notifications/cancelled", {"requestId":9})
        assert read(10)["result"]["isError"]
        assert browser("evaluate",function="()=>window.count")["result"]==3
        browser("resume",pauseId=cancelled,fail=True)
        browser("coverage_start", kind="css")
        browser("coverage_stop", kind="css")
        # Cancel while a page command is suspended inside a JavaScript
        # handler. The unrelated static route must survive that run.
        before = Page.visits.count("/entered")
        send("tools/call", {"name":"browser_run", "_meta":{"threadId":"a"}, "arguments":{
            "code":"""await page.exposeFunction("pauseCall",async()=>{
                   await page.evaluate(()=>fetch("/entered").then(r=>r.text()))
                   await page.waitForTimeout(20000)
               })
               await page.route("**/suspended",async route=>{
                 await page.evaluate(()=>window.pauseCall())
                 await route.continue()
               })
               return await page.evaluate(()=>fetch("/suspended").then(r=>r.text()))"""}}, 7)
        for _ in range(100):
            if Page.visits.count("/entered") > before:
                break
            time.sleep(.05)
        assert Page.visits.count("/entered") == before+1
        send("notifications/cancelled", {"requestId":7})
        assert [r["pattern"] for r in browser("route_list")["result"]] == ["**/mcp"]
        assert browser("evaluate", function="()=>typeof window.pauseCall")["result"]=="undefined"
        assert browser("evaluate", function="()=>fetch('/suspended').then(r=>r.status)")["result"] == 200
        assert browser("evaluate", function="()=>fetch('/mcp').then(r=>r.text())")["result"] == "local-only"
        browser("verify_element_visible", role="button", accessibleName="Submit")
        browser("verify_value", target=field, type="textbox", value="one")
        assert browser("evaluate", function="el=>el.value", target=field, format="json")["result"] == '"one"'
        assert browser("evaluate", function="async()=>123n", format="string")["result"] == "123"
        browser("evaluate", function="()=>{const file=document.createElement('input');file.type='file';file.id='picker';file.oncancel=()=>window.cancelled=true;document.body.append(file)}")
        browser("click", target="#picker")
        browser("file_upload")
        assert browser("evaluate", function="()=>window.cancelled")["result"] is True
        browser("file_upload", fail=True)
        browser("evaluate", function="""()=>{const a=document.createElement('a');
            a.href='/bytes';a.download='../remote.bin';a.click()}""")
        for _ in range(50):
            downloads = browser("downloads")["result"]
            if downloads:
                break
            time.sleep(.05)
        assert len(downloads) == 1, downloads
        handle = downloads[0]["id"]
        assert browser("download", id=handle)["result"]["state"] == "completed"
        piece=browser("download_read",id=handle,offset=253,length=10)["result"]
        assert piece["end"] and base64.b64decode(piece["base64"])==bytes([253,254,255])
        browser("download_read","b",id=handle,offset=0,fail=True)
        browser("download_read",id=handle,offset=0,length=0,fail=True)
        browser("download", "b", id=handle, fail=True)
        assert not (root / "remote.bin").exists()
        browser("download_save", id=handle, filename="../remote.bin", fail=True)
        allowed = "--browser-root" in options
        browser("download_save", id=handle, filename="approved.bin", fail=not allowed)
        browser("run",code='expect("test").toMatchSnapshot("../bad.txt")',fail=True)
        browser("run",code='expect("test").toMatchSnapshot("first.txt")',fail=True)
        if allowed:
            assert (root / "workspace" / "approved.bin").read_bytes() == bytes(range(256))
            assert (root / "workspace" / "first.txt").read_bytes()==b"test"
            browser("run",code='expect("test").toMatchSnapshot("first.txt")')
            browser("run",code='expect("other").toMatchSnapshot("first.txt")',fail=True)
            assert (root / "workspace" / "first.txt").read_bytes()==b"test"
        else:
            assert not (root / "workspace" / "first.txt").exists()
        browser("download_delete", id=handle)
        browser("download_read",id=handle,offset=0,fail=True)
        browser("download", id=handle, fail=True)
        assert browser("take_screenshot").startswith(b"\x89PNG")
        clipped=browser("take_screenshot",clip={"x":3,"y":8,"width":65,"height":21},mask=["button"],
                        maskColor="green",caret="initial",style="button {opacity: 0.5}",animations="disabled")
        assert int.from_bytes(clipped[16:20],"big")==65 and int.from_bytes(clipped[20:24],"big")==21
        browser("take_screenshot",quality=25,fail=True)
        browser("take_screenshot",maskColor="no such color",mask=["button"],fail=True)
        browser("take_screenshot", filename="../escape.png", fail=True)
        if "--browser-root" in options:
            browser("take_screenshot", filename="fixture.png")
            assert (root / "workspace" / "fixture.png").read_bytes().startswith(b"\x89PNG")
            browser("take_screenshot", filename="fixture.jpg")
            assert (root / "workspace" / "fixture.jpg").read_bytes().startswith(b"\xff\xd8")
            browser("take_screenshot", filename="fixture.png", fail=True)
        else:
            browser("take_screenshot", filename="fixture.png", fail=True)
        send("tools/call", {"name": "browser_wait_for", "arguments": {"time": 30},
                            "_meta": {"threadId": "a"}}, 5)
        time.sleep(.1)
        start = time.monotonic()
        # A blocked browser must not serialize other conversations.
        assert browser("evaluate", "b", function="()=>location.pathname")["result"] == "/other"
        assert time.monotonic() - start < 3
        send("notifications/cancelled", {"requestId": 5})
        assert len(browser("sessions")["sessions"]) == 1
        assert time.monotonic() - start < 3
        browser("close")
        assert browser("sessions")["sessions"] == []
        assert len(browser("sessions", "b")["sessions"]) == 1
        print(f"{len(names)-2} browser tools advertised. Isolation, navigation, script, route, files and cancellation passed.")


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Page) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            with tempfile.TemporaryDirectory() as folder:
                root = Path(folder)
                executable = Path(sys.argv[1]).resolve()
                url = "http://127.0.0.1:" + str(server.server_port)
                (root / "workspace").mkdir()
                (root / "browser.json").write_text(json.dumps(
                    {"presets": {
                        "testing": {"executable": os.environ["CH_TEST_BROWSER"]},
                        "source": {"executable": os.environ["CH_TEST_BROWSER"],"userDataDir":"cdp"},
                        "shared": {"cdpEndpoint":"remote-debugging://chromium","userDataDir":"cdp"}
                    }}))
                exercise(executable, root, url, environment={"BROWSER":"chromium","CAPS":"core"})
                (root/"defaults.ini").write_text("""
                    browser.browserName=firefox
                    browser.contextOptions.userAgent=file default
                    browser.contextOptions.viewport=700x500
                    snapshot.boxes=1
                    sessionName=file
                    codegen=java
                """)
                (root/"ready.js").write_text("window.environmentReady=42")
                exercise(executable,root,url,"--browser","--session-name=explicit",
                         "--viewport-size","730x460","--vision",environment={
                             "CONFIG":"defaults.ini","SESSION_NAME":"environment","BROWSER":"chromium",
                             "EXECUTABLE_PATH":os.environ["CH_TEST_BROWSER"],"HEADLESS":"1",
                             "INIT_SCRIPT":"ready.js","VIEWPORT_SIZE":"600x440","USER_AGENT":"Scoped host",
                             "CODEGEN":"python","SNAPSHOT_BOXES":"false","WEBMCP":"0","CAPS":"core"
                         })
                args = ["--browser", "--browser-preset", "testing","--browser-review-stdio"]
                check_http(executable,root,url)
                (root/"workspace"/"client path").mkdir()
                for extra in [[],["--ignore-roots"]]:
                    exercise(executable,root,url,*args,"--session-name","client-root",
                             "--browser-root","workspace",*extra)
                exercise(executable, root, url, "--preset", "testing", "--headless",
                         "--config", "cases", testing=True)
                (root/"samples.env").write_text("# local fixture\nDISPLAY='Alex Example+'\n")
                (root/"forms.json").write_text(json.dumps({
                    "browser":{"launchOptions":{"executablePath":os.environ["CH_TEST_BROWSER"]}},
                    "secrets":{"DISPLAY":"overridden","ALIAS":"Alex Example"},
                    "redactUrlParams":["ticket"]
                }))
                exercise(executable,root,url,"--browser","--config","forms.json",
                         "--secrets","samples.env","--browser-root",str(root/"workspace"),
                         "--output-dir",str(root/"form-output"),"--save-session")
                exercise(executable,root,url,*args,"--bind")
                (root/"invite.json").write_text(json.dumps({"browser":{"bind":"Local Review",
                    "launchOptions":{"executablePath":os.environ["CH_TEST_BROWSER"]}}}))
                exercise(executable,root,url,"--browser","--config","invite.json")
                setup=root/"setup"
                setup.mkdir()
                (setup/"content.ts").write_text("export const title:string='From relative import'")
                (setup/"first.ts").write_text("""
                    import {title} from './content'
                    export default async ({page})=>{
                        await page.setContent('<h1>'+title+'</h1>')
                        await page.addInitScript(()=>{window.setup='ready'})
                    }
                """)
                (setup/"early.js").write_text("window.seed=(window.seed||0)+1")
                (setup/"browser.json").write_text(json.dumps({"browser":{
                    "launchOptions":{"executablePath":os.environ["CH_TEST_BROWSER"]},
                    "initPage":["first.ts"],"initScript":["early.js"]}}))
                exercise(executable,root,url,"--browser","--config","setup/browser.json")
                (setup/"browser.ini").write_text(
                    "browser.launchOptions.executablePath="+json.dumps(os.environ["CH_TEST_BROWSER"])+
                    "\n[browser]\ninitPage[]=first.ts\ninitScript[]=early.js\n")
                exercise(executable,root,url,"--browser","--config","setup/browser.ini")
                (root/"broken.ts").write_text("export default async ()=>{throw Error('failed on purpose')}")
                exercise(executable,root,url,*args,"--init-page","broken.ts")
                (root/"page.ts").write_text("""
                    export default async ({page})=>{
                        await page.setContent('<h1>Hook installed</h1>')
                        const original=page.screenshot.bind(page)
                        let count:number=0
                        page.screenshot=async options=>{
                            if(++count===1)throw Error('first screenshot')
                            return original(options)
                        }
                    }
                """)
                (root/"route.js").write_text("""
                    export default async ({page})=>{
                        let visits=0
                        await page.route('**/hook',route=>route.fulfill({
                            status:200,contentType:'text/html',body:'<title>Served '+(++visits)+'</title>'}))
                    }
                """)
                exercise(executable,root,url,*args,"--init-page","page.ts","route.js",
                         "--browser-root",str(root/"workspace"))
                (root/"document test.html").write_text("<title>Local document</title>")
                (root/"read.js").write_text("async page=>page.title()")
                (root/"files.js").write_text("""
                    export default async ({page})=>{
                        const save=page.screenshot.bind(page)
                        page.screenshot=options=>save(options)
                    }
                """)
                exercise(executable,root,url,*args,"--init-page","files.js","--browser-root","workspace")
                exercise(executable,root,url,*args,"--init-page","files.js","--allow-unrestricted-file-access")
                exercise(executable,root,url,*args,"--session-name","remote-publisher")
                exercise(executable,root,url,*args,"--caps=core")
                exercise(executable,root,url,*args,"--caps=vision,testing","--no-webmcp")
                (root/"groups.json").write_text(json.dumps({"capabilities":["pdf","network"],
                    "webmcp":False,"browser":{"launchOptions":{"executablePath":os.environ["CH_TEST_BROWSER"],
                    "args":["--enable-features=WebMCP"]}}}))
                exercise(executable,root,url,"--browser","--config","groups.json")
                exercise(executable,root,url,*args,"--allowed-origins",url+";http://localhost:*",
                         "--blocked-origins","localhost:"+str(server.server_port),"--snapshot-mode","none")
                directory=root/"launch"
                directory.mkdir()
                (directory/"a.js").write_text("window.seed=(window.seed||0)+1")
                (directory/"state.json").write_text(json.dumps({"cookies":[],"origins":[{"origin":url,"localStorage":[{"name":"sample","value":"seed-value"}]}]}))
                (directory/"options.jsonc").write_text("// Host defaults\n"+json.dumps({
                    "browser":{"browserName":"chromium","launchOptions":{"executablePath":os.environ["CH_TEST_BROWSER"],"headless":False},
                               "contextOptions":{"userAgent":"FromFile","storageState":"state.json","viewport":{"width":681,"height":491}},
                               "initScript":["a.js"]},"snapshot":{"mode":"none"},"codegen":"python",
                    "sessionName":"from-file","timeouts":{"idle":45000}
                }))
                exercise(executable,root,url,"--browser","chromium","--config","launch/options.jsonc",
                         "--headless","--grant-permissions","geolocation","--isolated","--user-agent","CustomUA/2","--block-service-workers",
                         "--session-name","actual","--idle-timeout","34000")
                for language in ["typescript","python","java","csharp","none"]:
                    exercise(executable,root,url,*args,"--codegen",language)
                exercise(executable,root,url,*args,"--output-dir",str(root/"workspace"/"automatic"),
                         "--output-max-size","100","--save-session","--image-responses","omit",
                         "--file-paths","relative","--browser-root",str(root/"workspace"),
                         "--redact-url-params","ticket")
                exercise(executable,root,url,*args,"--image-responses","only","--snapshot-boxes")
                exercise(executable,root,url,*args,"--image-responses","omit","--snapshot-mode","none",
                         "--browser-root",str(root/"workspace"),"--redact-url-params","code,ticket",
                         "--console-level","warning","--test-id-attribute","data-qa","--snapshot-boxes",
                         "--timeout-action","800","--timeout-navigation","8000","--timeout-settle","20")
                exercise(executable, root, url, *args, "--mobile")
                exercise(executable, root, url, *args, "--device", "iPhone 15", "--viewport-size", "390x655")
                exercise(executable, root, url, *args)
                exercise(executable, root, url, *args, "--browser-root", str(root / "workspace"))
        finally:
            server.shutdown()
