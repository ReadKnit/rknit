"""Compare HTTP and Chrome on a tiny JavaScript book, using a temporary library."""

import subprocess
import sys
import tempfile
import threading
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Book(BaseHTTPRequestHandler):
    requests = Counter()
    unavailable = None
    pair = None
    lock = threading.Lock()
    active = peak = 0

    def log_message(self, *args):
        pass

    def do_HEAD(self):
        self.send_error(405)

    def do_GET(self):
        with Book.lock:
            Book.requests[self.path] += 1
        if self.path == Book.unavailable:
            self.send_error(404)
            return
        if self.path in ("/verify", "/challenge", "/limited"):
            self.send_response(200 if self.path == "/challenge" else 429)
            self.send_header("Content-Type", "text/html")
            if self.path == "/challenge":
                self.send_header("CF-Mitigated", "challenge")
            elif self.path == "/verify":
                self.send_header("X-Vercel-Mitigated", "challenge")
            else:
                self.send_header("Retry-After", "120")
            self.end_headers()
            self.wfile.write(b"<p>This is not a chapter.</p>")
            return
        if self.path == "/old":
            self.send_response(302)
            self.send_header("Location", "/book/new")
            self.end_headers()
            return
        if self.path in ("/book/new", "/plain"):
            self.send_response(200)
            self.send_header("Content-Type", "text/plain; name=html" if self.path == "/plain" else "text/html")
            self.end_headers()
            self.wfile.write(b'<article><p>Read the <a href="next.html">next chapter</a> for more information.</p></article>')
            return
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
            if Book.pair is not None:
                with Book.lock:
                    Book.active += 1
                    Book.peak = max(Book.peak, Book.active)
                    if Book.active == 2:
                        Book.pair.set()
                Book.pair.wait(timeout=3)
                with Book.lock:
                    Book.active -= 1
            content = f"<article><h1>Chapter {self.path[-1]}</h1><p>After JavaScript ran, the chapter appeared in full.</p></article>"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(f"""<!doctype html><title>Example book</title>
            <main><p>Loading the chapter...</p></main>
            <script>setTimeout(() => document.querySelector('main').innerHTML = '{content}', 300)</script>
            """.encode())


def compare(binary, directory, origin):
    cli = [binary, "--library", str(Path(directory) / "demo.sqlite")]
    url = origin + "/book"

    def run(*args):
        return subprocess.check_output([*cli, *args], text=True, timeout=45).strip()

    for flags in ([], ["--render"]):
        redirected = run("fetch", "--strict", *flags, origin + "/old")
        assert origin + "/book/next.html" in run("read", redirected, "1")
    plain = subprocess.run([*cli, "fetch", "--strict", origin + "/plain"], capture_output=True, text=True, timeout=45)
    assert plain.returncode != 0 and "not a web page" in plain.stderr, plain.stderr
    print("HTTP contents", run("toc", "--json", url), flush=True)
    book = run("fetch", "--strict", url + "/1")
    plain = run("read", book, "1")
    print("HTTP chapter\n" + plain, flush=True)
    print("Rendered contents\n" + run("toc", "--render", "--pages", url), flush=True)
    Book.pair = threading.Event()
    book = run("fetch", "--render", "--jobs", "2", "--strict", "--toc", "1", url)
    assert Book.peak == 2, "The chapter requests did not overlap"
    Book.pair = None
    for section in ("1", "2", "3"):
        text = run("read", book, section)
        print(text)
        assert f"Chapter {section}" in text and "appeared in full" in text
        assert "Loading the chapter" not in text
    assert run("refetch", "--render", "--strict", book) == book
    assert "appeared in full" in run("read", book, "3")
    Book.unavailable = "/book/2"
    partial = run("fetch", "--render", url + "/1", url + "/2")
    Book.unavailable = None
    run("retry", "--render", "--strict", partial)
    assert "appeared in full" in run("read", partial, "2")
    missing = subprocess.run([*cli, "toc", "--render", url + "/missing"], capture_output=True, text=True, timeout=45)
    assert missing.returncode != 0 and "HTTP 404" in missing.stderr, missing.stderr
    for path, status in (("/verify", 429), ("/challenge", 200), ("/limited", 429)):
        for flags in ([], ["--render"]):
            before = Book.requests[path]
            command = [*cli, "fetch", "--strict", *flags, origin + path]
            failure = subprocess.run(command, capture_output=True, text=True, timeout=45)
            assert failure.returncode != 0 and f"HTTP {status}" in failure.stderr, failure.stderr
            assert ("browser verification" in failure.stderr) == (path != "/limited"), failure.stderr
            if path == "/limited":
                assert "Retry-After" in failure.stderr, failure.stderr
            assert Book.requests[path] == before + 1, "Unexpected retry"


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("Usage: python3 scripts/try_render.py target/debug/rknit")
    with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1", 0), Book) as site:
        threading.Thread(target=site.serve_forever, daemon=True).start()
        try:
            compare(sys.argv[1], folder, f"http://127.0.0.1:{site.server_port}")
        finally:
            site.shutdown()
