"""Compare HTTP and Chrome on a tiny JavaScript book, using a temporary library."""

import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Book(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/book":
            self.send_response(302)
            self.send_header("Location", "/book/")
            self.end_headers()
            return
        if self.path == "/book/":
            content = "<nav><ol>" + "".join(
                f'<li><a href="{i}">Chapter {i}</a></li>' for i in range(1, 4)
            ) + "</ol></nav>"
        elif self.path in ("/book/1", "/book/2", "/book/3"):
            content = f"<article><h1>Chapter {self.path[-1]}</h1><p>After JavaScript ran, the chapter appeared in full.</p></article>"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        if self.command == "GET":
            self.wfile.write(f"""<!doctype html><title>Example book</title>
                <main><p>Loading the chapter...</p></main>
                <script>setTimeout(() => document.querySelector('main').innerHTML = '{content}', 300)</script>
                """.encode())

    do_HEAD = do_GET


def compare(binary, directory, url):
    def run(*args):
        command = [binary, "--library", str(Path(directory) / "demo.sqlite"), *args]
        return subprocess.check_output(command, text=True, timeout=45).strip()

    print("HTTP contents", run("toc", "--json", url), flush=True)
    book = run("fetch", "--strict", url + "/1")
    plain = run("read", book, "1")
    print("HTTP chapter\n" + plain, flush=True)
    print("Rendered contents\n" + run("toc", "--render", "--pages", url), flush=True)
    book = run("fetch", "--render", "--strict", "--toc", "1", url)
    for section in ("1", "2", "3"):
        text = run("read", book, section)
        print(text)
        assert f"Chapter {section}" in text and "appeared in full" in text
        assert "Loading the chapter" not in text
    missing = subprocess.run([binary, "toc", "--render", url + "/missing"], capture_output=True, text=True, timeout=45)
    assert missing.returncode != 0 and "HTTP 404" in missing.stderr, missing.stderr


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("Usage: python3 scripts/try_render.py target/debug/rknit")
    with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1", 0), Book) as site:
        threading.Thread(target=site.serve_forever, daemon=True).start()
        try:
            compare(sys.argv[1], folder, f"http://127.0.0.1:{site.server_port}/book")
        finally:
            site.shutdown()
