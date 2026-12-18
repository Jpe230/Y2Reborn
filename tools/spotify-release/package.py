"""Assemble a local release candidate from explicitly listed distributable inputs."""
from hashlib import sha256
from pathlib import Path
import zipfile
import io
import subprocess

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "out"
PAGES = ROOT / "tools/spotify-pages"
HERE = Path(__file__).resolve().parent
NAME = "Y2Reborn-Spotify-preview1"


def archive(entries):
    dest = io.BytesIO()
    with zipfile.ZipFile(dest, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for name, payload in sorted(entries.items()):
            if b"-----BEGIN OPENSSH PRIVATE KEY-----" in payload or b"/home/" in payload and name == "reborn":
                raise SystemExit("Unexpected private material or absolute build path")
            item = zipfile.ZipInfo(name)
            item.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(item, payload)
    return dest.getvalue()


def checksums(entries):
    return "".join(f"{sha256(data).hexdigest()}  {name}\n" for name, data in sorted(entries.items())).encode()


def main():
    site = archive({n: (PAGES / n).read_bytes() for n in ("index.html", "return.js", "_headers", "guide.html")})
    kit = {n: (OUT / "kit" / n).read_bytes() for n in ("reborn", "libpulse.so.0")}
    for data in kit.values():
        if data[:5] != b"\x7fELF\x01" or data[18:20] != b"\x28\x00":
            raise SystemExit("Expected 32-bit ARM binaries")
    kit["prepare.py"] = (HERE / "prepare.py").read_bytes()
    kit["README.md"] = (HERE / "README.md").read_bytes()
    kit["guide.html"] = (PAGES / "guide.html").read_bytes()
    kit["spotify-pages.zip"] = site
    kit["LICENSE"] = (ROOT / "LICENSE").read_bytes()
    paths = subprocess.check_output(["git", "ls-files", "vendor", "assets"], cwd=ROOT).decode().splitlines()
    for name in paths:
        if any(s in Path(name).name.upper() for s in ("LICENSE", "COPYING", "NOTICE", "-OFL.")):
            kit["notices/" + name] = (ROOT / name).read_bytes()
    kit["SHA256SUMS"] = checksums(kit)
    release = {NAME + ".zip": archive(kit), "spotify-pages.zip": site,
               NAME + ".patch": (OUT / "reviewed.patch").read_bytes()}
    dest = OUT / "release"
    dest.mkdir(exist_ok=True)
    if set(p.name for p in dest.iterdir()) - set(release) - {"SHA256SUMS"}:
        raise SystemExit("Unexpected files in release directory")
    for name, data in release.items():
        (dest / name).write_bytes(data)
    (dest / "SHA256SUMS").write_bytes(checksums(release))


if __name__ == "__main__":
    main()
