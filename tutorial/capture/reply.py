"""Optional fresh take of the first-message sequence on an isolated Ollama.

Supply an Ollama binary and a course-only copy of the model in the studio route.
No real user profile, account, existing daemon or desktop is used. The default
film and native reshoot both read the already recorded presentation instead.

The local relay buffers the service's exact bytes. Only show and handoff can
reach the harness. No tool invocation can escape the two-action exercise, even
if the model deviates from the single short prompt.
"""
from argparse import ArgumentParser
from contextlib import contextmanager, suppress
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
import json
import socket
import sys
import subprocess
import time

from check_header import isolated
from record import BUILD, ROOT, routes

MAX = 16 * 1024**2
STUDIO = routes()["studio"]
MODEL = STUDIO["model"]
LOOPBACK = "127.0.0.1"


def private(home):
    env = isolated(home)
    for k in ("APPDATA", "LOCALAPPDATA"):
        folder = home / k
        folder.mkdir(exist_ok=True)
        env[k] = str(folder)
    # Reject inherited proxy variables, keys, config, model selection and
    # any reference to a running user's Ollama. Retain system GPU paths.
    env.update(OLLAMA_NO_CLOUD="1", OLLAMA_NUM_PARALLEL="1", OLLAMA_CONTEXT_LENGTH="32768",
               RUST_MIN_STACK=str(12*1024**2), OLLAMA_MAX_LOADED_MODELS="1")
    return env


@contextmanager
def server(binary, models, room, context=32768):
    with socket.socket() as temp:
        temp.bind((LOOPBACK, 0))
        host = temp.getsockname()
    env = private(room)
    cache = BUILD / "cuda-cache"
    cache.mkdir(exist_ok=True)
    env.update(OLLAMA_HOST=f"{host[0]}:{host[1]}", OLLAMA_MODELS=str(models),
               CUDA_CACHE_PATH=str(cache), OLLAMA_CONTEXT_LENGTH=str(context))
    with (BUILD / "local-server.log").open("wb") as output:
        app = subprocess.Popen([binary,"serve"],env=env,cwd=room,stdout=output,stderr=subprocess.STDOUT)
        try:
            for _ in range(100):
                if app.poll() is not None:
                    raise RuntimeError("Ollama exited. Read the private local-server.log")
                try:
                    with socket.create_connection(host,timeout=.4):
                        break
                except OSError:
                    time.sleep(.15)
            else:
                raise RuntimeError("Ollama did not start")
            # The port opens before GPU discovery finishes. A first CUDA
            # load can take considerably longer than later invocations.
            result = subprocess.run([binary, "list"],env=env,cwd=room,timeout=150,check=True,
                                    capture_output=True,encoding="utf-8",errors="replace")
            row = next(line for line in result.stdout.splitlines() if line.split()[:1] == [MODEL])
            # Keep only the stable name needed in the classroom. A mutable
            # "seconds ago" timestamp doesn't belong in the visual example.
            print("ollama list",row.split()[0],flush=True)
            # Load the model and GPU kernels before starting the client's
            # request timeout. This call has no tool definitions and its
            # output cannot be used as a classroom response.
            service = HTTPConnection(*host,timeout=480)
            try:
                params = {"model":MODEL,"prompt":"Say OK.","stream":False,
                          "options":{"num_predict":1}}
                service.request("POST","/api/generate",json.dumps(params),
                                {"Content-Type":"application/json"})
                result = service.getresponse()
                if result.status != 200 or not json.loads(result.read(MAX)).get("done"):
                    raise ValueError("Could not warm up the local model")
                print("Local model ready",flush=True)
            finally:
                service.close()
            yield host
        finally:
            # This process was started here and has a random port. No
            # command can address or stop another person's Ollama service.
            if app.poll() is None:
                try:
                    subprocess.run([binary,"stop",MODEL],env=env,cwd=room,
                                   timeout=20,capture_output=True)
                finally:
                    app.terminate()
                    app.wait(timeout=20)


def check(data):
    """Return exactly what the model called, supporting both JSON and SSE."""
    text = data.decode("utf-8")
    if text.lstrip().startswith("{"):
        pieces = [json.loads(text)]
    else:
        pieces = [json.loads(row[5:].strip()) for row in text.splitlines()
                  if row.startswith("data:") and row[5:].strip() not in ("", "[DONE]")]
    if not pieces:
        raise ValueError("Empty response")
    calls = {}
    for part in pieces:
        for choice in part.get("choices",[]):
            token = choice.get("delta",choice.get("message",{}))
            if "function_call" in token and token["function_call"]:
                raise ValueError("Unexpected legacy function call")
            for idx,call in enumerate(token.get("tool_calls") or []):
                fn = call.get("function",{})
                pair = calls.setdefault(call.get("index",idx), ["",""])
                pair[0] += fn.get("name") or ""
                pair[1] += fn.get("arguments") or ""
    for name,args in calls.values():
        if name not in ("show","handoff"):
            raise ValueError("Unexpected tool in the calibration prompt")
        fields = json.loads(args)
        if not isinstance(fields,dict):
            raise ValueError("Invalid tool fields")
        # Some servers materialize optional, empty arrays in a result.
        # Nothing except text and a title may reach the card renderer.
        for key in ("files","options","table"):
            if fields.get(key) == []:
                del fields[key]
        if set(fields) - ({"title","text","wait_for_reply"} if name=="show" else {"completed","text"}):
            raise ValueError("Unexpected arguments in the calibration prompt")
    return [name for name,_ in calls.values()]


@contextmanager
def relay(host):
    class Fence(BaseHTTPRequestHandler):
        count = 0

        def log_message(self,*args):
            pass

        def do_POST(self):
            try:
                Fence.count += 1
                if self.path != "/v1/chat/completions" or Fence.count>8:
                    raise ValueError("Unexpected path or retry count")
                length = int(self.headers["Content-Length"])
                if not 0 < length < MAX:
                    raise ValueError("Unexpected body size")
                body = self.rfile.read(length)
                if json.loads(body)["model"] != MODEL:
                    raise ValueError("Unexpected model")
                service = HTTPConnection(*host,timeout=160)
                try:
                    service.request("POST",self.path,body,{"Content-Type":"application/json"})
                    reply = service.getresponse()
                    data = reply.read(MAX+1)
                    if reply.status!=200 or len(data)>MAX:
                        raise ValueError(f"Ollama status {reply.status}")
                    calls = check(data)
                    print("reply",Fence.count,calls,flush=True)
                    self.send_response(200)
                    self.send_header("Content-Type",reply.getheader("Content-Type"))
                    self.send_header("Content-Length",str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                finally:
                    service.close()
            except Exception as error:
                print(type(error).__name__,str(error)[:110],flush=True)
                with suppress(ConnectionError):
                    self.send_error(400,"Outside course fixture")
    with ThreadingHTTPServer((LOOPBACK,0),Fence) as gateway:
        task=Thread(target=gateway.serve_forever,daemon=True)
        task.start()
        try:
            yield f"http://{LOOPBACK}:{gateway.server_port}/v1"
        finally:
            gateway.shutdown()
            task.join()


def configure(home, url):
    """Use the same minimal permission profile for both product entry points."""
    provider = {"api":STUDIO["api"],"base_url":url,"models":[
        {"id":MODEL, **{k:STUDIO[k] for k in ("input", "output", "tools")}}]}
    settings = {"agent":{"model":"studio/"+MODEL,"shell":False,"max_subagents":0,
                         "file_access":"workspace"}}
    for name, obj in [("config",settings),("models",{"providers":{"studio":provider}})]:
        (home/(name+".json")).write_text(json.dumps(obj),encoding="utf-8")


def terminal(binary, host, home):
    """Exercise the exact prompts shown in the two terminal inserts.

    The actual commands emit JSON. Only the model key and message are
    relevant to a new user. Never export session identifiers or log paths.
    """
    sys.path.insert(0,str(ROOT))
    from notes import agent_call
    work = home / "work"
    work.mkdir(parents=True)
    with relay(host) as url:
        configure(home,url)
        def launch(argv):
            p = subprocess.run([binary,*argv],cwd=work,env=private(home),
                               capture_output=True,timeout=225,encoding="utf-8",errors="replace")
            if p.returncode:
                raise RuntimeError("CLI " + argv[0] + " failed: " + p.stderr[:160])
            return json.loads(p.stdout)
        key = "studio/" + MODEL
        assert key in launch(["models"])["models"]
        print("ch models",key,flush=True)
        command = agent_call()
        before, _, prompt = command.partition('"')
        assert before.split() == ["ch","agent","--model",key] and prompt.endswith('"')
        result = launch([*before.split()[1:],prompt[:-1]])
        if result.get("status") != "done" or result.get("message","").strip() != "OK":
            raise ValueError("Expected the completed CLI reply to consist of OK")
        # Keep only the three public strings the viewer can reproduce.
        # Never include session IDs, timing data or configuration paths.
        receipt = {"model":key, "command":command, "message":result["message"].strip()}
        (BUILD / "terminal.json").write_text(json.dumps(receipt,ensure_ascii=False,indent=2)
                                              + "\n",encoding="utf-8",newline="\n")
        print("ch agent replied OK",flush=True)


def run(args):
    lines=json.loads((ROOT/"lessons/prompts.json").read_text(encoding="utf-8"))
    records={}
    with TemporaryDirectory(dir=BUILD) as tmp:
        room=Path(tmp)
        with server(args.ollama.resolve(),args.models.resolve(),room,args.context) as host:
            if args.cli:
                # A small model may add a greeting or use an incomplete
                # handoff. Retry in a fresh home, never trim a longer
                # response to manufacture the two-letter message.
                for attempt in range(args.tries):
                    try:
                        terminal(args.cli.resolve(),host,room/f"terminal-{attempt}")
                        break
                    except ValueError:
                        if attempt+1 == args.tries:
                            raise
                        print("Repeat the terminal prompt in a new profile",flush=True)
            if not args.test:
                return
            for lang,word in [("zh","已连接"),("en","Connected")]:
                prompt=lines[lang+"/hello"]
                for attempt in range(args.tries):
                    home=room/f"user-{lang}-{attempt}"
                    work=home/"work"
                    work.mkdir(parents=True)
                    with relay(host) as url:
                        configure(home,url)
                        (home/"prompt.txt").write_text(prompt,encoding="utf-8")
                        cmd=[args.test.resolve(),"delivery::course_receive","--exact","--ignored","--nocapture"]
                        test=subprocess.run(cmd,cwd=work,env=private(home),capture_output=True,
                                            timeout=225,encoding="utf-8",errors="replace")
                    file=home/"presentation.json"
                    if test.returncode or not file.exists():
                        print(lang,"no card",test.stderr[:325],flush=True)
                        continue
                    card=json.loads(file.read_text(encoding="utf-8"))
                    if (word.lower() in card["text"].lower() and len(card["title"])<48
                            and len(card["text"])<56):
                        records[lang]={"prompt":prompt,"model":MODEL,"card":card}
                        print(lang,card["title"],card["text"],flush=True)
                        break
                if lang not in records:
                    raise ValueError("No short result in "+lang)
    args.output.write_text(json.dumps(records,ensure_ascii=False,indent=2)+"\n",
                           encoding="utf-8",newline="\n")
    print("Two actual presentations saved to",args.output.name)


if __name__=="__main__":
    parser=ArgumentParser(description=__doc__)
    parser.add_argument("--ollama",type=Path,required=True)
    parser.add_argument("--models",type=Path,required=True)
    parser.add_argument("--test",type=Path,help="Instrumented Harness test executable")
    parser.add_argument("--cli",type=Path,help="Also check the two terminal commands with this CLI")
    parser.add_argument("--context",type=int,default=32768)
    parser.add_argument("--tries",type=int,default=3)
    parser.add_argument("--output",type=Path,default=BUILD/"replies.json")
    args=parser.parse_args()
    if args.tries < 1:
        parser.error("--tries must be positive")
    if not args.cli and not args.test:
        parser.error("Pass --test, --cli or both")
    run(args)
