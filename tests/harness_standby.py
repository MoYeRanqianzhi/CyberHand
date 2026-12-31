"""Exercise real-time standby on Xvfb with a private PulseAudio pipe source.

The microphone receives generated samples exclusively. The loopback server
recognizes tones and supplies both turn decisions. This measures the desktop
and protocol path independently of any wake or speech model's accuracy.
"""
import argparse
import json
import math
import os
from pathlib import Path
from queue import Queue
import struct
import subprocess
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer

from benchmark import log, observe_idle
from harness import Exchange, Question, Xvfb, until
from resident import environment
from title_peer import serve_title


class Detector(Question):
    def do_GET(self):
        assert self.path == "/wake"
        frame = self.audio_socket()
        kind, setup = frame()
        assert kind == 129 and json.loads(setup) == {"keywords": ["Cyber Hand"]}
        self.server.connections += 1
        while True:
            kind, body = frame()
            if kind is None:
                return
            assert kind == 130 and len(body) == 1280
            self.server.received += len(body)
            if not any(body):
                continue
            payload = b'{"event":"wake","keyword":"Cyber Hand"}'
            self.wfile.write(bytes([129, len(payload)]) + payload)
            self.server.hits.put(time.monotonic())
            return

    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/turn":
            assert self.headers["Authorization"] == "Bearer loopback"
            assert self.headers["Content-Type"] == "audio/wav"
            assert data.startswith(b"RIFF") and len(data) > 6400
            answer = self.server.verdicts.get(timeout=5)
            self.server.observed.put(data)
            return self.respond({"finished": True, "directed_to_agent": answer})
        assert self.path == "/v1/chat/completions"
        payload = json.loads(data)
        if serve_title(self, payload):
            return
        return Exchange(payload).serve(self)


def write_audio(pipe, tone, stop):
    # Pace the named pipe at 16 kHz, rather than feeding an hour of PCM
    # in a tight loop. A pause in the test driver must not replay stale
    # packets in a burst. Never block shutdown on a disconnected reader.
    pattern = struct.pack("<320h", *(round(9000 * math.sin(math.tau * i / 40)) for i in range(320)))
    with pipe.open("r+b", buffering=0) as stream:
        os.set_blocking(stream.fileno(), False)
        due = time.monotonic()
        while not stop.is_set():
            stream.write(pattern if tone.is_set() else bytes(640))
            due = max(due + .02, time.monotonic())
            stop.wait(max(0, due - time.monotonic()))


def measure(app, home, server, desk, tone, seconds):
    addr = f"127.0.0.1:{server.server_port}"
    (home / "models.json").write_text(json.dumps({"providers": {"local": {
        "base_url": f"http://{addr}/v1", "models": [{"id": "voice", "input": ["text", "audio"]}]}}}))
    (home / "config.json").write_text('{"agent":{"model":"local/voice","shell":false}}')
    (home / "app.json").write_text(json.dumps({
        "microphone": "cyberhand_test_mic", "voice_wake": {
            "enabled": True, "keywords": "Cyber Hand", "api_key_env": "WAKE_TEST_KEY",
            "url": f"ws://{addr}/wake", "turn_url": f"http://{addr}/turn",
        }}))
    env = dict(environment(home), HOME=str(home), WAKE_TEST_KEY="loopback")
    proc = subprocess.Popen([app, "--background"], env=env)

    def control(op="status"):
        assert proc.poll() is None
        result = subprocess.run([app, op], env=env, capture_output=True, timeout=10)
        receipt = json.loads(result.stdout)
        if receipt.get("error") == "not_running":
            return {}
        assert result.returncode == 0 and receipt["pid"] == proc.pid, receipt
        return receipt

    def waiting():
        state = control()
        return state.get("wake_state") == "listening" and state["recording"] == "off"

    try:
        until(waiting, "no detector")
        until(lambda: server.connections, "no keyword configuration")
        assert not control()["visible"]
        observe_idle(proc.pid, seconds, connected=False)
        assert waiting() and not control()["visible"]
        log(quiet_seconds=seconds, wake_pcm_bytes=server.received, connections=server.connections)
        assert server.connections == 1 and server.received == 0
        assert server.pending.empty() and server.hits.empty()
        for directed in (False, True):
            # First try with the editor hidden, then with the same editor
            # open. Only a positive decision may reach the main model.
            server.verdicts.put(directed)
            started = time.monotonic()
            tone.set()
            hit = server.hits.get(timeout=8)
            until(lambda: desk.focused(proc.pid, "CyberHand Harness"), "voice editor did not open")
            state = control()
            assert state["recording"] == "listening" and state["input_mode"] == "voice", state
            opened = time.monotonic()
            time.sleep(.45)
            tone.clear()
            wav = server.observed.get(timeout=5)
            if directed:
                request = server.pending.get(timeout=8)
                assert request.recordings() == [wav]
                request.finish("received")
            until(lambda: waiting() and not control()["active"], "standby did not resume")
            assert server.pending.empty() and server.observed.empty()
            log(directed=directed, hit_ms=round(1000 * (hit - started), 2),
                editor_observed_ms=round(1000 * (opened - started), 2),
                wav_bytes=len(wav), detector_pcm_bytes=server.received)
        assert control("force-stop")["wake_state"] == "off"
    finally:
        tone.clear()
        # Only this isolated instance can be addressed by the test profile.
        if proc.poll() is None:
            subprocess.run([app, "force-stop"], env=env, capture_output=True, timeout=10)
            subprocess.run([app, "quit"], env=env, capture_output=True, timeout=10, check=True)
        assert proc.wait(timeout=10) == 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--seconds", type=float, default=10)
    args = parser.parse_args()
    if not __debug__ or not math.isfinite(args.seconds) or args.seconds < 6:
        parser.error("enable assertions and measure at least six seconds")
    desk = Xvfb()
    runtime = Path(os.environ["PULSE_RUNTIME_PATH"]).resolve(strict=True)
    pipe = runtime / "mic.pcm"
    assert os.environ["PULSE_SERVER"] == f"unix:{runtime}/native" and pipe.is_fifo()
    assert os.environ["PULSE_SOURCE"] == "cyberhand_test_mic"
    with tempfile.TemporaryDirectory() as home, ThreadingHTTPServer(("127.0.0.1", 0), Detector) as peer:
        peer.connections = peer.received = 0
        peer.hits, peer.verdicts, peer.observed, peer.pending = Queue(), Queue(), Queue(), Queue()
        stop, tone = threading.Event(), threading.Event()
        writer = threading.Thread(target=write_audio, args=(pipe, tone, stop), daemon=True)
        host = threading.Thread(target=peer.serve_forever, daemon=True)
        writer.start()
        host.start()
        try:
            measure(args.app.resolve(strict=True), Path(home), peer, desk, tone, args.seconds)
        finally:
            stop.set()
            peer.shutdown()
            writer.join()
            host.join()
            desk.lib.XCloseDisplay(desk.display)


if __name__ == "__main__":
    main()
