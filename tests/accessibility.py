"""Run two independent semantic operators against native Win32 or GTK controls.

Compare cursor positions with the pixels that change when the boxes are
checked. The full accessibility rectangle also contains text and blank space.
Only the disposable fixture is addressed.
"""
import ctypes as c
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, HTTPServer, ThreadingHTTPServer
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time

from resident import connection, cursor_presented, service
from title_peer import serve_title

binary = str(Path(sys.argv[1]).resolve())
daemon = "--daemon" in sys.argv[2:]
title = f"CyberHand semantic fixture {os.getpid()}"
labels = ["Blue task", "Green task"]
field_text = 'CyberHand 中文 "quoted" & test'
dialog_title = title + " details"
protected = "fixture-password-471"
extended_text = "验证✓" * 250
ptr, integer, string = c.c_void_p, c.c_int, c.c_char_p


def bind(lib, name, result, *params):
    f = getattr(lib, name)
    f.restype, f.argtypes = result, list(params)
    return f


def settle():
    # Pump toolkit messages until the disposable window has been mapped.
    for _ in range(120):
        pump()
        time.sleep(.005)


if os.name == "nt":
    import ctypes.wintypes as w
    import struct
    u = c.windll.user32
    u.SetProcessDpiAwarenessContext(ptr(-4))
    create = bind(u, "CreateWindowExW", ptr, w.DWORD, w.LPCWSTR, w.LPCWSTR,
                  w.DWORD, integer, integer, integer, integer, ptr, ptr, ptr, ptr)
    left, top = 80, 120
    if "--secondary" in sys.argv or "--span" in sys.argv:
        # Enumerate independently of CyberHand. The fixture must work with
        # negative origins and cannot assume the second output is on the right.
        monitors = []

        @c.WINFUNCTYPE(w.BOOL, ptr, ptr, c.POINTER(w.RECT), w.LPARAM)
        def collect(_monitor, _dc, area, _data):
            r = area.contents
            monitors.append((r.left, r.top, r.right, r.bottom))
            return True

        assert u.EnumDisplayMonitors(None, None, collect, 0)
        secondary = [r for r in monitors if r[:2] != (0, 0)]
        assert secondary, "requires a second monitor"
        x, y, right, bottom = secondary[0]
        left, top = x + 80, y + 120
        if "--span" in sys.argv:
            edge = u.GetSystemMetrics(0) if x > 0 else 0
            assert (x == edge or right == edge) and max(y, 0) + 350 <= min(bottom, u.GetSystemMetrics(1))
            left, top = edge - 190, max(y, 0) + 120
    window = create(0, "STATIC", title, 0x00CF0000, left, top, 400, 230, None, None, None, None)
    assert window
    # BS_LEFTTEXT puts the second indicator to the right of its label.
    # Both rows are deliberately much wider than their contents.
    controls = [create(0, "BUTTON", label, 0x50010003 | (0x20 if i else 0), 25, 25+60*i, 255, 46,
                       window, i+1, None, None) for i, label in enumerate(labels)]
    assert all(controls)
    entry = create(0, "EDIT", "", 0x50810080, 25, 137, 280, 26, window, 3, None, None)
    assert entry

    def field_value():
        # Count UTF-16 code units, including surrogate pairs in long input.
        buf = c.create_unicode_buffer(u.GetWindowTextLengthW(ptr(entry)) + 1)
        u.GetWindowTextW(ptr(entry), buf, len(buf))
        return buf.value

    msg = w.MSG()

    def pump():
        while u.PeekMessageW(c.byref(msg), None, 0, 0, 1):
            u.TranslateMessage(c.byref(msg))
            u.DispatchMessageW(c.byref(msg))

    def state():
        point = w.POINT()
        assert u.GetCursorPos(c.byref(point))
        return point.x, point.y, u.GetForegroundWindow()

    def checked():
        return [u.SendMessageW(ptr(hwnd), 0xF0, 0, 0) == 1 for hwnd in controls]

    def rect(hwnd):
        bounds = w.RECT()
        assert u.GetWindowRect(ptr(hwnd), c.byref(bounds))
        return bounds.left, bounds.top, bounds.right, bounds.bottom

    def locations(_palette):
        # Measure the visible native windows, not positions claimed in JSON.
        # The arrow tip lies eight scaled pixels inside its transparent margin.
        points = set()
        hwnd = 0
        while hwnd := u.FindWindowExW(None, ptr(hwnd), "STATIC", "CyberHand cursor"):
            if cursor_presented(hwnd):
                bounds = w.RECT()
                if u.GetWindowRect(ptr(hwnd), c.byref(bounds)):
                    offset = round(8 * u.GetDpiForWindow(ptr(hwnd)) / 96)
                    points.add((bounds.left + offset, bounds.top + offset))
        return points

    gdi = c.windll.gdi32
    memory_dc = bind(gdi, "CreateCompatibleDC", ptr, ptr)
    dib = bind(gdi, "CreateDIBSection", ptr, ptr, string, w.UINT, ptr, ptr, w.DWORD)
    select = bind(gdi, "SelectObject", ptr, ptr, ptr)

    def button_pixels(hwnd):
        # Ask the real control to paint its client area into a top-down
        # 32-bit bitmap. Screen crops can include a window transition or
        # another application. The cursor is measured independently.
        l, t, r, b = rect(hwnd)
        info = struct.pack("<IiiHH24x", 40, r-l, t-b, 1, 32)
        data = ptr()
        dc = memory_dc(None)
        assert dc
        try:
            bmp = dib(dc, info, 0, c.byref(data), None, 0)
            assert bmp and data
            previous = select(dc, bmp)
            try:
                assert previous
                # WM_PRINTCLIENT asks the child itself to erase the background
                # and draw the client area, without capturing a top-level frame.
                u.SendMessageW(ptr(hwnd), 0x318, ptr(dc), 0x0C)
                assert gdi.GdiFlush()
                return c.string_at(data, (r-l)*(b-t)*4)
            finally:
                select(dc, previous)
                gdi.DeleteObject(ptr(bmp))
        finally:
            gdi.DeleteDC(ptr(dc))

    def reference():
        # Calibrate while hidden so both paints have identical focus, hover
        # and animation state. UIA can also redraw a focus cue around the
        # text, which would make a later screenshot diff include the label.
        boxes = []
        for hwnd in controls:
            x, y, right, bottom = rect(hwnd)
            off = button_pixels(hwnd)
            u.SendMessageW(ptr(hwnd), 0xF1, 1, 0)  # BM_SETCHECK
            on = button_pixels(hwnd)
            u.SendMessageW(ptr(hwnd), 0xF1, 0, 0)
            # Only compare BGR. The fourth byte of a BI_RGB bitmap is unused.
            changed = [divmod(i//4, right-x) for i, (a, b) in enumerate(zip(off, on))
                       if i % 4 != 3 and abs(a-b) > 48]
            assert changed, "checkbox did not repaint"
            ys, xs = zip(*changed)
            assert max(xs)-min(xs) < bottom-y, (min(xs), max(xs), min(ys), max(ys))
            boxes.append((x+min(xs), y+min(ys), x+max(xs)+1, y+max(ys)+1))
        assert checked() == [False, False]
        u.ShowWindow(ptr(window), 4)
        assert u.SetWindowPos(ptr(window), ptr(-1), 0, 0, 0, 0, 0x13)  # topmost, no activation
        if "--cover" in sys.argv[2:]:
            # Both controls remain accessible, but a desktop hit test now
            # finds this unrelated window instead of the right-aligned box.
            blocker = create(0x08000080, "STATIC", "Cover", 0x80000000, left, top,
                             400, 230, None, None, None, None)
            assert blocker
            u.ShowWindow(ptr(blocker), 4)
            assert u.SetWindowPos(ptr(blocker), ptr(-1), 0, 0, 0, 0, 0x13)
        settle()
        return boxes

    def verify_tips(boxes, drawn):
        print("visible indicators", boxes, "overlay tips", drawn, flush=True)
        assert len(drawn) == len(boxes)
        for l, t, r, b in boxes:
            # A two-pixel error can still be inside the box when a 150%
            # hotspot is applied on a 125% display. Check the center too.
            assert any(abs(x - (l+r)//2) <= 1 and abs(y - (t+b)//2) <= 1
                       for x, y in drawn), (boxes, drawn)

else:
    gtk = c.CDLL("libgtk-3.so.0")
    bind(gtk, "g_set_prgname", None, string)(b"cyberhand-fixture")
    bind(gtk, "g_set_application_name", None, string)(b"CyberHand Fixture")
    bind(gtk, "gtk_init", None, ptr, ptr)(None, None)
    window = bind(gtk, "gtk_window_new", ptr, integer)(0)
    bind(gtk, "gtk_window_set_title", None, ptr, string)(window, title.encode())
    bind(gtk, "gtk_window_set_default_size", None, ptr, integer, integer)(window, 400, 200)
    box = bind(gtk, "gtk_box_new", ptr, integer, integer)(1, 8)
    add = bind(gtk, "gtk_container_add", None, ptr, ptr)
    add(window, box)
    button = bind(gtk, "gtk_check_button_new_with_label", ptr, string)
    controls = [button(label.encode()) for label in labels]
    for item in controls:
        add(box, item)
    entry = bind(gtk, "gtk_entry_new", ptr)()
    add(box, entry)
    get_text = bind(gtk, "gtk_entry_get_text", string, ptr)

    def field_value():
        return get_text(entry).decode()

    bind(gtk, "gtk_widget_show_all", None, ptr)(window)
    iterate = bind(gtk, "gtk_main_iteration_do", integer, integer)
    pending = bind(gtk, "gtk_events_pending", integer)
    toggle = bind(gtk, "gtk_toggle_button_get_active", integer, ptr)
    display = bind(gtk, "gdk_display_get_default", ptr)()
    seat = bind(gtk, "gdk_display_get_default_seat", ptr, ptr)(display)
    pointer = bind(gtk, "gdk_seat_get_pointer", ptr, ptr)(seat)
    position = bind(gtk, "gdk_device_get_position", None, ptr, ptr, ptr, ptr)
    active = bind(gtk, "gtk_window_is_active", integer, ptr)

    def pump():
        while pending():
            iterate(0)

    def state():
        x, y = integer(), integer()
        position(pointer, None, c.byref(x), c.byref(y))
        return x.value, y.value, active(window)

    def checked():
        return [bool(toggle(item)) for item in controls]

    # Read the composed X11 pixels in the fixture only. The 400-pixel width
    # gives an aligned RGB row without padding.
    root = bind(gtk, "gdk_get_default_root_window", ptr)()
    surface = bind(gtk, "gtk_widget_get_window", ptr, ptr)(window)
    origin = bind(gtk, "gdk_window_get_origin", integer, ptr, ptr, ptr)
    grab = bind(gtk, "gdk_pixbuf_get_from_window", ptr, ptr, integer, integer, integer, integer)
    pixels = bind(gtk, "gdk_pixbuf_get_pixels", ptr, ptr)
    byte_length = bind(gtk, "gdk_pixbuf_get_byte_length", c.c_size_t, ptr)
    unref = bind(gtk, "g_object_unref", None, ptr)

    def capture():
        x, y = integer(), integer()
        origin(surface, c.byref(x), c.byref(y))
        # Both GTK rows are at the top of the 400-pixel-wide fixture.
        buf = grab(root, x.value, y.value, 400, 100)
        assert buf
        try:
            size = byte_length(buf)
            assert size == 400 * 100 * 3, "expected the full RGB fixture crop"
            return c.string_at(pixels(buf), size)
        finally:
            unref(buf)

    def reference():
        settle()
        return capture()

    def locations(palette):
        # The first pair of opaque colored pixels lies just inside the arrow,
        # above its badge. This detects the actual on-screen drawing on X11.
        frame = capture()
        points = set()
        for color in palette:
            i = frame.find(bytes.fromhex(color[1:]) * 2)
            if i >= 0 and i % 3 == 0:
                points.add((i // 3 % 400, i // 1200))
        return points

    def verify_tips(before, drawn):
        after = capture()
        print("visible X11 arrow pixels", drawn, flush=True)
        assert len(drawn) == len(controls)
        for x, y in drawn:
            # Account for the white outline and for the theme's check mark.
            # The indicator itself must have changed beside the arrow tip.
            assert any(abs(after[i] - before[i]) > 48
                       for row in range(max(0, y-3), min(100, y+4))
                       for i in range(row*1200 + max(0, x-3)*3, row*1200 + min(400, x+4)*3)), (x, y)


def nodes(data):
    if isinstance(data, list):
        for item in data:
            yield from nodes(item)
    elif isinstance(data, dict):
        yield data
        for item in data.values():
            yield from nodes(item)


class SemanticModel(BaseHTTPRequestHandler):
    """Address a fresh ref on each turn, with no image or physical input."""

    def log_message(self, *args):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        request = json.loads(body)
        if serve_title(self, request):
            return
        assert b"image_url" not in body
        names = {tool["function"]["name"] for tool in request["tools"]}
        assert {"glob", "grep", "handoff"} <= names and "screenshot" not in names
        observation, status = request["messages"][-1]["content"]
        tree = json.loads(observation["text"].split("(untrusted data): ", 1)[1])
        item, = [n for n in nodes(tree) if n.get("name") == labels[0] and n.get("ref_id")]
        self.server.refs.append(item["ref_id"])
        index = len(self.server.refs)
        assert body.count(b"<runtime>") == 1
        assert f"Turn: {index}\n" in status["text"]
        # Interleave note calls with live controls. A new tree must follow
        # the paired tool result, and only control changes count as input.
        if index in (1, 3):
            name, args = (("write", {"path": "check.md", "content": labels[0]}) if index == 1
                          else ("grep", {"pattern": labels[0], "glob": "*.md"}))
            message = {"tool_calls": [{"id": f"call_{index}", "type": "function",
                                       "function": {"name": name, "arguments": json.dumps(args)}}]}
        elif index in (2, 4):
            receipt = request["messages"][-2]
            assert receipt["role"] == "tool" and receipt["tool_call_id"] == f"call_{index-1}"
            result = json.loads(receipt["content"])["result"]
            if index == 2:
                assert result["written"]
            else:
                assert result["items"][0]["text"] == labels[0]
            action = {"type": "uncheck" if index == 2 else "check", "ref": item["ref_id"]}
            message = {"content": json.dumps(action)}
        else:
            message = {"content": json.dumps({"type": "handoff", "completed": True, "text": "verified"})}
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        reason = "tool_calls" if "tool_calls" in message else "stop"
        self.wfile.write(json.dumps({"choices": [{"message": message, "finish_reason": reason}]}).encode())


class TwoPointers(BaseHTTPRequestHandler):
    """Require overlapping live desktop leases, then reuse both histories."""

    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if serve_title(self, body):
            return
        try:
            if body["model"] == "worker":
                # Neither execution model can finish until both have read
                # an actual tree. Serial dispatch cannot pass this barrier.
                observation, status = body["messages"][-1]["content"]
                tree = observation["text"]
                assert "(untrusted data): " in tree and protected not in tree
                assert "Turn: 1\n" in status["text"] and "Active task:" not in status["text"]
                self.server.arrival.wait(timeout=10)
                message = {"tool_calls": [dict(id="ready", type="function",
                                               function=dict(name="handoff", arguments=json.dumps(
                                                   dict(completed=True, text="ready"))))]}
            else:
                message = self.main_turn(body["messages"])
        except Exception as error:
            self.server.errors.append(error)
            self.send_error(400)
            return
        reason = "tool_calls" if "tool_calls" in message else "stop"
        data = json.dumps({"choices": [{"message": message, "finish_reason": reason}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def main_turn(self, messages):
        targets = self.server.targets
        step = self.server.step
        self.server.step += 1
        calls = []
        if step:
            previous = [json.loads(m["content"]) for m in messages if m["role"] == "tool"][-2:]
            assert [r.get("pointer_id") for r in previous] == list(targets), previous
            assert all(r["status"] == ("done" if step == 1 else "ok") for r in previous), previous
            assert len({r["id"] for r in previous}) == len({r["session"] for r in previous}) == 2
            assert len({r["cursor_color"] for r in previous}) == 2
            if step == 1:
                assert all(r["transport"] == "accessibility" for r in previous)
                self.server.sessions = {r["pointer_id"]: r["session"] for r in previous}
            else:
                assert {r["pointer_id"]: r["session"] for r in previous} == self.server.sessions
        if step == 3:
            for r in previous:
                assert r["data"][-1]["node"]["value"] == r["pointer_id"]
            calls.append(("handoff", dict(completed=True, text="verified")))
        else:
            assert step < 3
            for i, (pointer, window_id) in enumerate(targets.items()):
                args = dict(pointer_id=pointer, window_id=window_id)
                if step == 0:
                    args["task"] = "Inspect this window"
                elif step == 1:
                    args["observe"] = "snapshot"
                else:
                    field, = [node for node in previous[i]["data"][0]["nodes"]
                              if node["role"] == "textfield" and node["enabled"] and not node.get("password")]
                    args["actions"] = [dict(type="set-value", ref=field["ref_id"], text=pointer),
                                       dict(type="read", ref=field["ref_id"])]
                calls.append(("computer_use" if step else "computer_exec", args))
        return {"tool_calls": [dict(id=f"c_{step}_{i}", type="function",
                                    function=dict(name=name, arguments=json.dumps(args)))
                               for i, (name, args) in enumerate(calls)]}


def exercise_pointers(env):
    windows = caller(env)("--no-cursor", "--app", title, "list-windows")["data"]["windows"]
    pair = {w["title"]: w["id"] for w in windows}
    with ThreadingHTTPServer(("127.0.0.1", 0), TwoPointers) as server, tempfile.TemporaryDirectory() as store:
        server.targets = {"first": pair[title], "details": pair[dialog_title]}
        server.step, server.errors, server.arrival = 0, [], threading.Barrier(2)
        provider = dict(api="openai-completions", base_url=f"http://127.0.0.1:{server.server_port}/v1",
                        models=[{"id": "main"}, {"id": "worker"}])
        root = Path(store)
        (root / "models.json").write_text(json.dumps({"providers": {"test": provider}}))
        (root / "config.json").write_text(json.dumps(dict(
            agent=dict(model="test/main", shell=False), exec=dict(model="test/worker"))))
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            proc = subprocess.run([binary, "agent", "Check both fixture windows"], capture_output=True,
                                  env=dict(env, CYBERHAND_HOME=store), timeout=40,
                                  creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
            if server.errors:
                raise server.errors[0]
            assert proc.returncode == 0, (proc.stdout, proc.stderr)
            result = json.loads(proc.stdout)
            assert result["status"] == "done" and server.step == 4, result
            assert result["pointers"] == server.sessions
        finally:
            server.shutdown()
            thread.join()


def caller(env):
    def call(*args, fail=False, command="use"):
        p = subprocess.run([binary, command, "--input", "accessibility", *args],
                           capture_output=True, env=env, timeout=40,
                           creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        result = json.loads(p.stdout)
        assert (p.returncode != 0) == fail, (args, result.get("error"), p.stderr)
        if command == "use" and not fail:
            assert result["execution"] == ("daemon" if daemon else "once"), result.get("error")
        return result
    return call


def run(env, palette):
    call = caller(env)

    windows = call("--no-cursor", "list-windows")["data"]
    matches = [item for item in nodes(windows) if item.get("title") == title]
    assert len(matches) == 1, matches
    target = matches[0]
    wid = target["id"]
    assert wid and target["bounds"]["width"] > 0 and target["bounds"]["height"] > 0, target
    for selector in [("--window-id", wid), ("--app", title.swapcase())]:
        listed = call("--no-cursor", *selector, "list-windows")["data"]["windows"]
        assert [w["id"] for w in listed] == [wid], listed
    assert call("--no-cursor", "--window-id", "missing", "list-windows")["data"]["windows"] == []

    def snapshot():
        return call("--window-id", wid, "snapshot")

    with ThreadPoolExecutor(max_workers=2) as pool:
        tasks = list(pool.map(lambda _: snapshot(), range(2)))
        assert len({x["session"] for x in tasks}) == 2
        assert len({x["cursor_color"] for x in tasks}) == 2
        palette.extend(x["cursor_color"] for x in tasks)
        refs = []
        for task, label in zip(tasks, labels):
            matched = [n for n in nodes(task["data"]) if n.get("name") == label and n.get("ref_id")]
            assert len(matched) == 1, task["data"]
            refs.append(matched[0]["ref_id"])
            index = Path(env["CYBERHAND_HOME"]) / "sessions" / (task["session"] + ".refs")
            raw = index.read_text(encoding="utf-8")
            saved = json.loads(raw)
            assert saved["snapshot"] == refs[-1].split(":")[0][1:]
            assert label not in raw and title not in raw and "bounds" not in raw
            if os.name == "nt":
                assert saved["owner"]["hwnd"] == window
        # A reference belonging to the other snapshot namespace cannot land.
        call("--session", tasks[1]["session"], "check", refs[0], fail=True)
        call("--session", tasks[1]["session"], "read", refs[0], fail=True)

        def operate(i):
            return call("--session", tasks[i]["session"], "check", refs[i])

        done = list(pool.map(operate, range(2)))
        assert [x["cursor_color"] for x in done] == [x["cursor_color"] for x in tasks]
    args = ["--session", tasks[0]["session"], "--window-id", wid]
    assert call(*args, "--cursor-color", "#BA4871", "snapshot")["cursor_color"] == "#ba4871"
    # A new observation invalidates earlier references even within a task.
    call(*args, "--no-cursor", "uncheck", refs[0], fail=True)
    fresh = call(*args, "snapshot")
    assert fresh["cursor_color"] == "#ba4871"
    boxes = [n for n in nodes(fresh["data"]) if n.get("role") == "checkbox"]
    assert len(boxes) == 2 and all(n["checked"] for n in boxes), boxes
    fields = [n for n in nodes(fresh["data"]) if n.get("role") == "textfield"]
    assert len(fields) == 1, fresh["data"]
    field = fields[0]
    assert all(key in field for key in ("bounds", "focusable", "focused", "enabled", "offscreen"))
    call(*args, "--no-cursor", "set-value", field["ref_id"], field_text)
    # The live value changes without refreshing the tree or invalidating
    # sibling controls. Neither read nor find needs physical input.
    value = call(*args, "--no-cursor", "read", field["ref_id"])["data"]
    assert value["action"] == "read" and value["node"]["ref_id"] == field["ref_id"]
    assert value["node"]["value"] == field_text, value
    call("--session", fresh["session"], "--window-id", "missing", "--no-cursor",
         "read", field["ref_id"], fail=True)
    call(*args, "--no-cursor", "check", field["ref_id"], fail=True)
    call(*args, "--no-cursor", "check", boxes[0]["ref_id"])
    call(*args, "--no-cursor", "toggle", boxes[0]["ref_id"])
    call(*args, "--no-cursor", "click", boxes[0]["ref_id"])
    # Neither a supplied selector nor a newer generation can retarget an action.
    call("--session", fresh["session"], "--window-id", "missing", "--no-cursor",
         "toggle", boxes[0]["ref_id"], fail=True)
    verified = call(*args, "--no-cursor", "snapshot")
    assert all(n["checked"] for n in nodes(verified["data"]) if n.get("role") == "checkbox")
    query = "bLuE tAsK"
    found = call(*args, "--no-cursor", "find", "--role", "CheckBox", "--name", query)["data"]
    item, = found["nodes"]
    assert item["name"] == labels[0] and found["window"]["id"] == wid and not found["truncated"]
    assert call(*args, "--no-cursor", "read", item["ref_id"])["data"]["node"]["checked"]
    empty = call(*args, "--no-cursor", "find", "--role", "button", "--name", query)["data"]
    assert empty["nodes"] == [] and empty["snapshot_id"] != found["snapshot_id"]
    call(*args, "--no-cursor", "read", item["ref_id"], fail=True)
    if daemon:
        with connection(binary, env) as send:
            prefix = ["--input", "accessibility", *args, "--no-cursor"]
            match = send(*prefix, "find", "--role", "textfield")
            control, = match["data"]["nodes"]
            node = send(*prefix, "read", control["ref_id"])["data"]["node"]
            assert node["value"] == field_text, node
    used_index = Path(env["CYBERHAND_HOME"]) / "sessions" / (fresh["session"] + ".refs")
    for path in [used_index, used_index.with_suffix(".jsonl")]:
        content = path.read_text(encoding="utf-8")
        assert field_text not in content and query not in content
    with HTTPServer(("127.0.0.1", 0), SemanticModel) as server:
        server.refs = []
        model = dict(model="gpt-6.1-terra", supports_skydive=True,
                     image_url=f"http://127.0.0.1:{server.server_port}/chat/completions")
        home = Path(env["CYBERHAND_HOME"])
        (home / "config.json").write_text(json.dumps(dict(default="test", models={"test": model})))
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            call(*args, "--vision", "single", "inspect", fail=True, command="exec")
            result = call(*args, "inspect", command="exec")
            assert result["transport"] == "accessibility" and result["status"] == "done", result
            assert result["frames"] == 0 and result["actions"] == 2, result
            assert len(set(server.refs)) == 5, server.refs
            log = (home / "sessions" / (result["session"] + ".jsonl")).read_text(encoding="utf-8")
            assert labels[0] not in log
        finally:
            server.shutdown()
            thread.join()
    return [x["cursor_color"] for x in done]


def exercise_script(env):
    """Find, edit and verify a field using only the interpreter's desktop API."""
    text = 'Script "汉字" & data'
    script = """
        const listed = await tools.computer_use({app:args.title, observe:"list-windows"})
        const windows = listed.data[0].windows.filter(w => w.title === args.title)
        if (windows.length !== 1) throw Error("expected the test window")
        const window_id = windows[0].id
        const act = actions => tools.computer_use({window_id, actions})
        const found = await act([{type:"find", role:"textfield"}])
        const nodes = found.data[0].nodes
        if (nodes.length !== 1) throw Error("expected one field")
        const ref = nodes[0].ref_id
        await act([{type:"set-value", ref, text:args.text}])
        const read = await act([{type:"read", ref}])
        return {ref, value:read.data[0].node.value}
    """
    proc = subprocess.run([binary, "run", "--no-cursor", "--file", "-", "--args",
                           json.dumps(dict(title=title, text=text))],
                          input=script.encode(), env=env, capture_output=True, timeout=30,
                          creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    receipt = json.loads(proc.stdout)
    assert proc.returncode == 0 and receipt["status"] == "ok", receipt
    assert receipt["calls"] == receipt["executed"] == 4, receipt
    assert receipt["result"]["value"] == text
    # A fresh process must also be able to resolve the script's last
    # reference. Preserve the field contents for the modal window checks.
    return receipt["session"], receipt["result"]["ref"], text


def details():
    """Create a second, overlapping window only for the control tests."""
    if os.name == "nt":
        panel = create(0, "STATIC", dialog_title, 0x00CF0000, left + 90, top + 60,
                       420, 310, window, None, None, None)
        assert panel
        password = create(0, "EDIT", protected, 0x508100A0, 12, 12, 330, 28,
                          panel, 1, None, None)
        disabled = create(0, "EDIT", "Disabled", 0x58810080, 12, 50, 330, 28,
                          panel, 2, None, None)
        field = create(0, "EDIT", extended_text, 0x50810080, 12, 88, 330, 28,
                       panel, 3, None, None)
        choices = create(0, "LISTBOX", "", 0x50810001 | (0x800 if daemon else 0), 12, 128, 160, 114,
                         panel, 4, None, None)
        multiple = create(0, "LISTBOX", "", 0x50810009, 190, 128, 160, 114,
                          panel, 5, None, None)
        assert password and disabled and field and choices and multiple
        for control, names in [(choices, ("First", "Second")), (multiple, ("Third", "Fourth"))]:
            for i, name in enumerate(names):
                assert u.SendMessageW(ptr(control), 0x180, 0, c.c_wchar_p(name)) == i
            if control == multiple or daemon:
                # Keep the first choice for both LBS_MULTIPLESEL and LBS_EXTENDEDSEL.
                assert u.SendMessageW(ptr(control), 0x185, 1, 0) == 0  # LB_SETSEL

        def selected():
            assert all(u.SendMessageW(ptr(multiple), 0x187, i, 0) == 1 for i in range(2))
            if daemon:
                return all(u.SendMessageW(ptr(choices), 0x187, i, 0) == 1 for i in range(2))
            return u.SendMessageW(ptr(choices), 0x188, 0, 0) == 1  # LB_GETCURSEL

        u.ShowWindow(ptr(panel), 4)  # Never activate the test on the user's behalf.
        focused = bind(u, "GetFocus", ptr)
        def modal(enabled):
            # A Win32 modal loop disables the owner but leaves its child
            # styles alone. Change only the fixture's own top-level window.
            u.EnableWindow(ptr(window), not enabled)
            assert bool(u.IsWindowEnabled(ptr(window))) != enabled

        return selected, lambda: focused() == field, modal, lambda: u.DestroyWindow(ptr(panel))

    panel = gtk.gtk_window_new(0)
    gtk.gtk_window_set_title(panel, dialog_title.encode())
    bind(gtk, "gtk_window_set_transient_for", None, ptr, ptr)(panel, window)
    rows = gtk.gtk_box_new(1, 6)
    add(panel, rows)
    password, disabled, field = (gtk.gtk_entry_new() for _ in range(3))
    set_text = bind(gtk, "gtk_entry_set_text", None, ptr, string)
    bind(gtk, "gtk_entry_set_visibility", None, ptr, integer)(password, 0)
    bind(gtk, "gtk_widget_set_sensitive", None, ptr, integer)(disabled, 0)
    accessible = bind(gtk, "gtk_widget_get_accessible", ptr, ptr)
    set_name = bind(gtk, "atk_object_set_name", None, ptr, string)
    # A careless provider can put private text in the accessible name too.
    set_name(accessible(password), protected.encode())
    for control, value in [(password, protected), (disabled, "Disabled"), (field, extended_text)]:
        set_text(control, value.encode())
        add(rows, control)
    choices = bind(gtk, "gtk_list_box_new", ptr)()
    add(rows, choices)
    if daemon:
        bind(gtk, "gtk_list_box_set_selection_mode", None, ptr, integer)(choices, 3)
    make_row = bind(gtk, "gtk_list_box_row_new", ptr)
    label = bind(gtk, "gtk_label_new", ptr, string)
    items = []
    for name in [b"First", b"Second"]:
        row = make_row()
        items.append(row)
        add(row, label(name))
        add(choices, row)
        set_name(accessible(row), name)
    if daemon:
        bind(gtk, "gtk_list_box_select_row", None, ptr, ptr)(choices, items[0])
    selected = bind(gtk, "gtk_list_box_row_is_selected", integer, ptr)
    focused = bind(gtk, "gtk_widget_has_focus", integer, ptr)
    destroy = bind(gtk, "gtk_widget_destroy", None, ptr)
    modal = bind(gtk, "gtk_window_set_modal", None, ptr, integer)
    gtk.gtk_widget_show_all(panel)
    return (lambda: [bool(selected(row)) for row in items] == [daemon, True],
            lambda: bool(focused(field)), lambda enabled: modal(panel, enabled), lambda: destroy(panel))


def exercise_details(env):
    call = caller(env)
    windows = call("--no-cursor", "--app", title, "list-windows")["data"]["windows"]
    pair = {w["title"]: w for w in windows}
    assert len(windows) == 2 and set(pair) == {title, dialog_title}, windows
    call("--no-cursor", "--app", title, "snapshot", fail=True)
    panel = pair[dialog_title]
    if not pair[title]["active"]:
        background = call("--window-id", pair[title]["id"], "--no-cursor", "find", "--role", "textfield")
        target, = background["data"]["nodes"]
        call("--session", background["session"], "--no-cursor", "focus", target["ref_id"], fail=True)
    result = call("--window-id", panel["id"], "--no-cursor", "snapshot")
    sid = result["session"]
    args = ["--session", sid, "--window-id", panel["id"], "--no-cursor"]
    fields = [n for n in result["data"]["nodes"] if n["role"] == "textfield"]
    assert len(fields) == 3, result["data"]
    password, = [n for n in fields if n.get("password")]
    disabled, = [n for n in fields if not n["enabled"]]
    field, = [n for n in fields if n["enabled"] and not n.get("password")]
    assert protected not in json.dumps(result) and "name" not in password and "value" not in password
    assert field["value_truncated"] and extended_text.startswith(field["value"])

    def read(item):
        return call(*args, "read", item["ref_id"])["data"]["node"]

    hidden = read(password)
    assert hidden["password"] and "name" not in hidden and "value" not in hidden
    assert not read(disabled)["enabled"] and read(field)["value"] == extended_text
    call(*args, "set-value", disabled["ref_id"], "must not change", fail=True)
    call(*args, "focus", disabled["ref_id"], fail=True)
    call(*args, "select", field["ref_id"], fail=True)
    call("--session", sid, "--no-cursor", "--window-id", pair[title]["id"],
         "read", field["ref_id"], fail=True)
    rows = {n["name"]: n for n in result["data"]["nodes"] if n["role"] == "listitem"}
    lists = [("First", "Second", daemon)]
    if os.name == "nt":
        lists.append(("Third", "Fourth", True))
    for first, second, multi in lists:
        if multi:
            assert read(rows[first])["selected"]
        for _ in range(2):
            call(*args, "select", rows[second]["ref_id"])
            assert read(rows[second])["selected"]
            assert read(rows[first])["selected"] == multi, (first, second)
    if panel["active"]:
        if os.name != "nt" and "XDG_CACHE_HOME" in env:
            import fcntl
            lock = Path(env["XDG_CACHE_HOME"]) / "cyberhand" / "desktop.lock"
            with lock.open("rb") as lease:
                fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
                assert read(field)["enabled"]
                error = call(*args, "focus", field["ref_id"], fail=True)["error"]
                assert "coordinate input is busy" in error, error
        call(*args, "focus", field["ref_id"])
        assert read(field)["focused"]
        focused = call(*args, "find", "--role", "textfield", "--focused")["data"]["nodes"]
        assert len(focused) == 1 and focused[0]["value"] == field["value"]
    else:
        call(*args, "focus", field["ref_id"], fail=True)
    # A query cannot disclose even the accessible name of a password.
    assert call(*args, "find", "--name", protected)["data"]["nodes"] == []
    for suffix in [".refs", ".jsonl"]:
        assert protected not in (Path(env["CYBERHAND_HOME"]) / "sessions" / (sid + suffix)).read_text()
    found = call(*args, "find", "--role", "textfield")["data"]["nodes"]
    return panel["active"], [*args, "read", found[0]["ref_id"]]


if __name__ == "__main__":
    before = reference()
    initial = state()
    drawn = set()
    palette = []
    samples = {initial}
    with tempfile.TemporaryDirectory() as store, ExitStack() as stack, ThreadPoolExecutor(max_workers=2) as pool:
        env = dict(os.environ, CYBERHAND_HOME=store, PATH="")
        env.pop("CYBERHAND_SESSION", None)
        if daemon:
            stack.enter_context(service(binary, env))
        job = pool.submit(run, env, palette)
        count = 0
        while not job.done():
            pump()
            samples.add(state())
            if os.name == "nt" or (palette and len(drawn) < 2 and count % 3 == 0):
                drawn.update(locations(palette))
            count += 1
            time.sleep(.003)
        colors = job.result()
        pump()
        assert checked() == [True, True], checked()
        assert field_value() == field_text, field_value()
        verify_tips(before, drawn)
        assert len(samples) == 1, ("pointer deltas and foreground changes",
                                   [(x-initial[0], y-initial[1], focus != initial[2], focus == window)
                                    for x, y, focus in list(samples)[:10]])
        def responsive(fn, *args, **kwargs):
            future = pool.submit(fn, *args, **kwargs)
            while not future.done():
                pump()
                time.sleep(.002)
            return future.result()

        if daemon:
            def uncheck(send, label):
                args = ["--input", "accessibility", "--app", title]
                task = send(*args, "find", "--role", "checkbox", "--name", label)
                item, = task["data"]["nodes"]
                args.extend(["--session", task["session"]])
                reply = send(*args, "uncheck", item["ref_id"])
                assert reply["status"] == "ok", reply
                read = send(*args, "--no-cursor", "read", item["ref_id"])
                assert not read["data"]["node"]["checked"]
                return reply["cursor_color"], [*args, "check", item["ref_id"]]

            # Measure both live markers in one sample after the ordinary
            # 650 ms fade. A union of positions could pass with just one
            # marker jumping between two controls.
            with connection(binary, env) as first:
                with connection(binary, env) as second:
                    first_job = pool.submit(uncheck, first, labels[0])
                    second_color, restore_second = responsive(uncheck, second, labels[1])
                    first_color, restore_first = responsive(first_job.result)
                    pair = [first_color, second_color]
                    assert first_color != second_color and checked() == [False, False]
                    responsive(time.sleep, .8)
                    retained = locations(pair)
                    assert retained == drawn, (retained, drawn)
                    assert responsive(second, *restore_second)["status"] == "ok"
                # Closing one bridge must release only its own marker. The
                # remaining bridge can still use its original control ref.
                settle()
                assert locations(pair) == {min(drawn, key=lambda p: p[1])}
                assert checked() == [False, True] and state() == initial
                assert responsive(first, *restore_first)["status"] == "ok"
            settle()
            assert not locations(pair) and checked() == [True, True]
            assert state() == initial

        if not daemon:
            session, ref, text = responsive(exercise_script, env)
            assert field_value() == text and state() == initial
            responsive(caller(env), "--session", session, "--no-cursor", "set-value", ref, field_text)
            assert field_value() == field_text and state() == initial

        # Keep a verified ref across the transition. Modality must block
        # updates to the original window, even if the old field still
        # reports enabled. A modeless popup must not block that same ref.
        call = caller(env)
        owner = responsive(call, "--app", title, "--no-cursor", "find", "--role", "textfield")
        target, = owner["data"]["nodes"]
        original = ["--session", owner["session"], "--no-cursor"]
        selected, focused, modal, close = details()
        modal(True)
        settle()
        assert responsive(call, *original, "read", target["ref_id"])["data"]["node"]["value"] == field_text
        responsive(call, *original, "set-value", target["ref_id"], "blocked", fail=True)
        assert field_value() == field_text
        was_active, stale = responsive(exercise_details, env)
        pump()
        assert selected() and focused() == was_active
        assert state()[:2] == initial[:2] and field_value() == field_text
        modal(False)
        settle()
        responsive(call, *original, "set-value", target["ref_id"], "modeless")
        assert field_value() == "modeless"
        if not daemon:
            original_state = state()
            responsive(exercise_pointers, env)
            assert field_value() == "first" and state() == original_state
        close()
        settle()
        responsive(caller(env), *stale, fail=True)
        print(json.dumps(dict(platform=sys.platform, daemon=daemon, checked=checked(), colors=colors,
                              custom="#ba4871", pointer_and_focus_samples=count,
                              verified_selection=True, verified_focus=was_active)))
