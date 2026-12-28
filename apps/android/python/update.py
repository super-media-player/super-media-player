"""Keeps yt-dlp up to date: sites like YouTube change often, and old versions
stop working. The app runs this (src/ytdl.rs), with the Python it has anyway.

    update.py <packaged yt-dlp> <folder for newer ones> <program> <seconds>

In the folder, `current` links to the version in use; the launcher takes the
packaged one when there is none. Looks for a new version when the last look is
longer ago than so many seconds (-1: don't look). Prints one line:

    using <version>             nothing changed
    updated <version>           this one is used from now on

Exit code 1 and the reason on stderr: it could not look, or the new one does
not work. The version before stays in use.
"""

import hashlib
import io
import os
import re
import shutil
import subprocess
import sys
import time
import urllib.parse
import urllib.request
import zipfile

RELEASES = os.environ.get(
    "SMP_YTDLP_RELEASES", "https://github.com/yt-dlp/yt-dlp/releases"
)
VERSION = re.compile(r"\d{4}\.\d{1,2}\.\d{1,2}(\.\d+)?")
MOST = 40 * 1024 * 1024
ALLOWED_HOSTS = ("github.com", "githubusercontent.com")
MAX_FILES = 5000
MAX_UNCOMPRESSED = 150 * 1024 * 1024


def number(version):
    return tuple(int(part) for part in version.split("."))


def version_in(folder):
    """The version of the yt-dlp there, without running it."""
    try:
        with open(os.path.join(folder, "yt_dlp", "version.py"), encoding="utf-8") as f:
            found = re.search(r"__version__ = '([^']+)'", f.read())
    except OSError:
        return None
    return found[1] if found and VERSION.fullmatch(found[1]) else None


def remove(path):
    if os.path.islink(path) or os.path.isfile(path):
        os.remove(path)
    else:
        shutil.rmtree(path, ignore_errors=True)


def _is_local_test():
    env = os.environ.get("SMP_YTDLP_RELEASES")
    if not env:
        return False
    parsed = urllib.parse.urlparse(env)
    return parsed.scheme == "http" and parsed.hostname == "127.0.0.1"


def validate_url(url):
    parsed = urllib.parse.urlparse(url)
    if _is_local_test():
        if parsed.scheme == "http" and parsed.hostname == "127.0.0.1":
            return
        raise ValueError(f"disallowed URL: {url}")
    if parsed.scheme != "https":
        raise ValueError(f"only https URLs are allowed: {url}")
    host = (parsed.hostname or "").lower()
    if not host or not any(host == h or host.endswith("." + h) for h in ALLOWED_HOSTS):
        raise ValueError(f"disallowed host: {host}")


class SafeRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        validate_url(newurl)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def open_page(url):
    validate_url(url)
    request = urllib.request.Request(url, headers={"User-Agent": "SuperMediaPlayer"})
    opener = urllib.request.build_opener(SafeRedirectHandler())
    return opener.open(request, timeout=20)


def download(url):
    with open_page(url) as page:
        data = page.read(MOST + 1)
    if len(data) > MOST:
        raise ValueError("the file is too large")
    return data


def latest():
    # "latest" leads to the page of the newest one.
    with open_page(f"{RELEASES}/latest") as page:
        version = page.geturl().rstrip("/").rsplit("/", 1)[-1]
    if not VERSION.fullmatch(version):
        raise ValueError(f"no version in {page.geturl()}")
    return version


def extract_safe(archive, folder):
    os.makedirs(folder, exist_ok=True)
    dest = os.path.realpath(folder)
    prefix = dest + os.sep
    infos = archive.infolist()
    if len(infos) > MAX_FILES:
        raise ValueError("archive has too many files")
    total = 0
    for info in infos:
        mode = (info.external_attr >> 16) & 0o170000
        if mode == 0o120000:
            raise ValueError(f"symlink in archive: {info.filename}")
        if mode not in (0, 0o100000, 0o040000):
            raise ValueError(f"unsupported entry type in archive: {info.filename}")
        name = info.filename
        if not name or name.startswith(("/", "\\")) or "\\" in name or os.path.isabs(name):
            raise ValueError(f"unsafe path in archive: {name}")
        target = os.path.realpath(os.path.join(dest, name))
        if info.is_dir():
            if target != dest and not target.startswith(prefix):
                raise ValueError(f"unsafe path in archive: {name}")
            os.makedirs(target, exist_ok=True)
            continue
        if not target.startswith(prefix):
            raise ValueError(f"unsafe path in archive: {name}")
        os.makedirs(os.path.dirname(target), exist_ok=True)
        with archive.open(info, "r") as src, open(target, "wb") as dst:
            while True:
                chunk = src.read(65536)
                if not chunk:
                    break
                total += len(chunk)
                if total > MAX_UNCOMPRESSED:
                    raise ValueError("archive exceeds maximum uncompressed size")
                dst.write(chunk)


def fetch(version, folder, program):
    """Download, check and try it. Leaves it in `folder`."""
    base = f"{RELEASES}/download/{version}"
    sums = download(f"{base}/SHA2-256SUMS").decode()
    want = [line.split()[0] for line in sums.splitlines() if line.split()[1:] == ["yt-dlp"]]
    data = download(f"{base}/yt-dlp")
    if want != [hashlib.sha256(data).hexdigest()]:
        raise ValueError("the download is damaged: wrong checksum")
    remove(folder)
    try:
        with zipfile.ZipFile(io.BytesIO(data)) as archive:
            extract_safe(archive, folder)
        # It may want a newer Python. This also prepares its files: the first run
        # is slow.
        environment = dict(os.environ, SMP_YTDLP=folder, SMP_YTDLP_NEW="")
        run = subprocess.run(
            [program, "--version"], env=environment, capture_output=True, text=True, timeout=180
        )
        if run.returncode != 0 or run.stdout.strip() != version:
            problem = run.stderr.strip().splitlines()[-1:] or [f"exit code {run.returncode}"]
            raise ValueError(f"{version} does not run: {problem[0]}")
    except BaseException:
        remove(folder)
        raise


def use(version, store):
    """From one moment to the next: a link may be looked up right now."""
    link = os.path.join(store, "link.new")
    remove(link)
    os.symlink(version, link)
    os.replace(link, os.path.join(store, "current"))


def due(stamp, seconds):
    if seconds < 0:
        return False
    try:
        age = time.time() - os.path.getmtime(stamp)
    except OSError:
        return True
    # (Below 0: the clock was wrong.)
    return age < 0 or age >= seconds


def main(packaged, store, program, seconds):
    os.makedirs(store, exist_ok=True)
    current = os.path.join(store, "current")
    stamp = os.path.join(store, "looked")
    own = version_in(packaged)
    now = version_in(current)
    # The app itself was updated, or an update was cut off.
    if now and own and number(now) <= number(own):
        now = None
    if not now:
        remove(current)
        now = own
    keep = {os.path.basename(os.path.realpath(current)), "current", "looked", "broken"}

    if not due(stamp, float(seconds)):
        for name in set(os.listdir(store)) - keep:
            remove(os.path.join(store, name))
        if now:
            print("using", now)
        return

    new = latest()
    broken = os.path.join(store, "broken")
    try:
        with open(broken, encoding="utf-8") as f:
            skip = f.read()
    except OSError:
        skip = ""
    if number(new) <= number(now or "0") or (new == skip and float(seconds) > 0):
        if now:
            print("using", now)
    else:
        folder = os.path.join(store, new)
        try:
            fetch(new, folder, program)
        except (ValueError, subprocess.SubprocessError, zipfile.BadZipFile):
            remove(folder)
            # Not the same one again each time; only when the user asks.
            with open(broken, "w", encoding="utf-8") as f:
                f.write(new)
            raise
        use(new, store)
        # The one before may still be looking up a link: it goes at the next start.
        print("updated", new)
    with open(stamp, "w", encoding="utf-8"):
        pass


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except Exception as e:  # noqa: BLE001 - the app shows its own words
        sys.exit(f"{type(e).__name__}: {e}")
