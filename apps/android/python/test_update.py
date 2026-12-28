"""python3 -I apps/android/python/test_update.py: tests update.py against a
pretend GitHub on this computer."""

import hashlib
import http.server
import io
import os
import subprocess
import sys
import tempfile
import threading
import unittest
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))


def yt_dlp(version, says=None):
    """A release file: a line for Unix, then a zip."""
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as z:
        z.writestr("__main__.py", f"print({(says or version)!r})\n")
        z.writestr("yt_dlp/version.py", f"__version__ = '{version}'\n")
    return b"#!/usr/bin/env python3\n" + data.getvalue()


class GitHub(http.server.BaseHTTPRequestHandler):
    latest = ""
    file = b""
    sums = ""
    redirect = None
    asked = []

    def do_GET(self):
        self.asked.append(self.path)
        answers = {
            f"/tag/{self.latest}": b"page",
            f"/download/{self.latest}/SHA2-256SUMS": self.sums.encode(),
            f"/download/{self.latest}/yt-dlp": self.file,
        }
        if self.path == "/latest":
            self.send_response(302)
            self.send_header("Location", self.redirect or f"/tag/{self.latest}")
            self.end_headers()
        elif self.path in answers:
            self.send_response(200)
            self.end_headers()
            self.wfile.write(answers[self.path])
        else:
            self.send_error(404)

    def log_message(self, *args):
        pass


class Update(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.packaged = os.path.join(folder.name, "packaged")
        self.store = os.path.join(folder.name, "store")
        # What launcher.c does.
        self.program = os.path.join(folder.name, "program")
        with open(self.program, "w", encoding="utf-8") as f:
            f.write(f'#!/bin/sh\nexec {sys.executable} "$SMP_YTDLP" "$@"\n')
        os.chmod(self.program, 0o755)
        self.package("2026.11.23")
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), GitHub)
        self.addCleanup(self.server.server_close)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.shutdown)
        GitHub.redirect = None
        GitHub.asked.clear()

    def package(self, version):
        with zipfile.ZipFile(io.BytesIO(yt_dlp(version))) as z:
            z.extractall(self.packaged)

    def release(self, version, says=None, damaged=False):
        GitHub.latest = version
        GitHub.file = yt_dlp(version, says)
        digest = hashlib.sha256(GitHub.file).hexdigest()
        if damaged:
            digest = "0" * 64
        GitHub.sums = f"{'1' * 64}  yt-dlp.exe\n{digest}  yt-dlp\n"

    def run_it(self, seconds=0, releases=None):
        environment = dict(
            os.environ,
            SMP_YTDLP_RELEASES=releases or f"http://127.0.0.1:{self.server.server_port}",
        )
        script = os.path.join(HERE, "update.py")
        command = [sys.executable, "-I", script, self.packaged, self.store, self.program]
        run = subprocess.run(
            [*command, str(seconds)], env=environment, capture_output=True, text=True
        )
        return run.returncode, (run.stdout or run.stderr).strip()

    def in_use(self):
        current = os.path.join(self.store, "current")
        return os.readlink(current) if os.path.lexists(current) else None

    def test_updates_once(self):
        self.release("2026.12.12")
        self.assertEqual(self.run_it(), (0, "updated 2026.12.12"))
        self.assertEqual(self.in_use(), "2026.12.12")
        self.assertEqual(self.run_it(), (0, "using 2026.12.12"))
        self.assertEqual(GitHub.asked.count("/download/2026.12.12/yt-dlp"), 1)
        # An older one that a running yt-dlp may use goes at the next start.
        self.release("2026.12.12.1")
        self.assertEqual(self.run_it(), (0, "updated 2026.12.12.1"))
        self.assertIn("2026.12.12", os.listdir(self.store))
        self.assertEqual(self.run_it(-1), (0, "using 2026.12.12.1"))
        self.assertNotIn("2026.12.12", os.listdir(self.store))

    def test_looks_only_now_and_then(self):
        self.release("2026.11.23")
        self.assertEqual(self.run_it(-1), (0, "using 2026.11.23"))
        self.assertEqual(GitHub.asked, [])
        self.assertEqual(self.run_it(3600), (0, "using 2026.11.23"))
        asked = len(GitHub.asked)
        self.assertEqual(self.run_it(3600), (0, "using 2026.11.23"))
        self.assertEqual(len(GitHub.asked), asked)
        self.assertEqual(self.in_use(), None)

    def test_keeps_the_old_one_when_the_new_one_is_bad(self):
        self.release("2026.12.12")
        self.run_it()
        for change in ({"damaged": True}, {"says": "other"}):
            with self.subTest(change):
                self.release("2026.12.20", **change)
                code, text = self.run_it()
                self.assertEqual(code, 1, text)
                self.assertEqual(self.in_use(), "2026.12.12")
                self.assertNotIn("2026.12.20", os.listdir(self.store))
        # Not again by itself, but when asked.
        stamp = os.path.join(self.store, "looked")
        os.utime(stamp, (0, 0))
        self.assertEqual(self.run_it(60), (0, "using 2026.12.12"))
        self.release("2026.12.20")
        self.assertEqual(self.run_it(0), (0, "updated 2026.12.20"))

    def test_the_package_wins_when_it_is_newer(self):
        self.release("2026.12.12")
        self.run_it()
        self.package("2027.1.5")
        self.assertEqual(self.run_it(-1), (0, "using 2027.1.5"))
        self.assertEqual(self.in_use(), None)
        self.assertEqual(self.run_it(0), (0, "using 2027.1.5"))

    def test_no_connection(self):
        self.release("2026.12.12")
        self.server.shutdown()
        self.server.server_close()
        code, text = self.run_it()
        self.assertEqual(code, 1)
        self.assertNotIn("Traceback", text)
        self.assertNotIn("looked", os.listdir(self.store))

    def _release_raw(self, version, data):
        GitHub.latest = version
        GitHub.file = data
        digest = hashlib.sha256(data).hexdigest()
        GitHub.sums = f"{digest}  yt-dlp\n"

    def test_rejects_zip_slip_and_symlinks(self):
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w") as z:
            z.writestr("../escaped.txt", "evil")
            z.writestr("__main__.py", "print('2026.12.12')\n")
            z.writestr("yt_dlp/version.py", "__version__ = '2026.12.12'\n")
        self._release_raw("2026.12.12", buf.getvalue())
        code, text = self.run_it()
        self.assertEqual(code, 1, text)
        self.assertIn("unsafe path", text)
        self.assertFalse(os.path.exists(os.path.join(self.store, "escaped.txt")))
        self.assertNotIn("2026.12.12", os.listdir(self.store))

        # Symlink inside archive must also be rejected.
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w") as z:
            link = zipfile.ZipInfo("evil_link")
            link.external_attr = (0o120777) << 16
            z.writestr(link, "/etc/passwd")
            z.writestr("__main__.py", "print('2026.12.13')\n")
            z.writestr("yt_dlp/version.py", "__version__ = '2026.12.13'\n")
        self._release_raw("2026.12.13", buf.getvalue())
        code, text = self.run_it()
        self.assertEqual(code, 1, text)
        self.assertIn("symlink", text)
        self.assertNotIn("2026.12.13", os.listdir(self.store))

    def test_rejects_uncompressed_size_cap(self):
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as z:
            with z.open("bomb.bin", "w") as f:
                chunk = b"\x00" * (1024 * 1024)
                for _ in range(151):
                    f.write(chunk)
        self._release_raw("2026.12.14", buf.getvalue())
        code, text = self.run_it()
        self.assertEqual(code, 1, text)
        self.assertIn("maximum uncompressed size", text)
        self.assertNotIn("2026.12.14", os.listdir(self.store))

    def test_rejects_non_https_and_bad_redirects(self):
        self.release("2026.12.15")
        # Plain HTTP to non-loopback host is rejected before any network call.
        code, text = self.run_it(releases="http://example.com/releases")
        self.assertEqual(code, 1, text)
        self.assertIn("https", text.lower())

        # Redirect off allowed host/scheme is rejected.
        GitHub.redirect = "http://example.com/tag/2026.12.15"
        code, text = self.run_it()
        self.assertEqual(code, 1, text)
        self.assertIn("disallowed", text.lower())


if __name__ == "__main__":
    unittest.main()
