"""Serve only the packaged demo catalogue, and only on this computer.

No third-party dependencies, write access, listing of local directories or
access to browser profiles. Keep the default in sync with lamps.js. The
production test imports this file from the unpacked archive on a random port.
"""
from argparse import ArgumentParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
PAGES = {"/": ("index.html", "text/html; charset=utf-8"),
         "/face.ttf": ("Inter.ttf", "font/ttf")}
for i in range(1, 97):
    PAGES[f"/lamp/{i:02}"] = (f"pages/{i:02}.html", "text/html; charset=utf-8")
    PAGES[f"/img/{i:02}.jpg"] = (f"img/{i:02}.jpg", "image/jpeg")


class Catalog(BaseHTTPRequestHandler):
    def do_GET(self):
        asset = PAGES.get(self.path)
        if not asset:
            self.send_error(404)
            return
        file, mime = asset
        path = HERE / file
        if not path.is_file() or not path.resolve().is_relative_to(HERE):
            self.send_error(404)
            return
        data = path.read_bytes()
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("Content-Security-Policy",
                         "default-src 'self'; script-src 'unsafe-inline'; "
                         "style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'")
        try:
            self.end_headers()
            self.wfile.write(data)
        except (BrokenPipeError, ConnectionAbortedError, ConnectionResetError):
            # Opening the first product cancels outstanding thumbnails from
            # the index. The browser has already left, so there is no socket
            # for a retry. Let real read errors and bad routes surface above.
            self.close_connection = True

    def log_message(self, *_):
        pass


def server(port=49327):
    # Deliberately no public host option. These are fictional offline prices.
    for file, _ in PAGES.values():
        if not (HERE / file).is_file():
            raise FileNotFoundError("Extract the whole archive first. Missing " + file)
    return ThreadingHTTPServer(("127.0.0.1", port), Catalog)


if __name__ == "__main__":
    args = ArgumentParser(description=__doc__)
    args.add_argument("--port", type=int, default=49327)
    with server(args.parse_args().port) as local:
        print(f"Candeo    http://127.0.0.1:{local.server_port}/    Ctrl+C", flush=True)
        try:
            local.serve_forever()
        except KeyboardInterrupt:
            pass
