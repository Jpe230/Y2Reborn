#!/usr/bin/env python3
"""Create a private, offline Y2Linux baseline-322 upgrade. Never writes to a device."""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import zipfile

BASE = "Y2Linux-1.0.0-beta.9.3.69-first-install"
ZIP_HASH = "27f699f45fa9ce4cc1565901ad5104eec68b9f09ab9eeedc78fac16c081e6343"
# Reviewed Linux ARM32 downloads. Stop on upstream changes even for identical version labels.
SOLOIST = {
    "91f5298e4449757cf80217a41e289694b5b9c55bbc9018a1dcde0aaf795d398f":
        "eb13f23bc72f53eb340cd0d965408c53fa82a7327493d571b48e8dcd8f9a996f",
    "53afb3da623ccaa1298e4cfbc9704911b228d9bc5e4b70d045a5cf60eb8eab1e":
        "292556ef7e7049f8c6aa3842bec5a1c62904bf31a35fd27ce623897db5bd26f0",
}
SCATTER = "MT6582_preserve_data_scatter.txt"
ROOT = "Y2ROOT.img"
FILES = (ROOT, "BOOTIMG.img", SCATTER)
REMOVE = (
    "/etc/init.d/S50dropbear", "/usr/libexec/y2/ssh-supervise",
    "/usr/sbin/dropbear", "/usr/libexec/y2-sftp-server", "/root/.ssh",
    "/usr/bin/ssh", "/usr/bin/scp", "/usr/bin/dbclient",
    "/usr/bin/dropbearkey", "/usr/bin/dropbearconvert", "/usr/bin/reborn",
)
ABSENT = (
    "/etc/init.d/S51y2-dev-wifi-ssh", "/etc/ssh/authorized_keys",
    "/root/.ssh/authorized_keys", "/data/reborn/state/spotify-auth.json",
    "/usr/sbin/sshd", "/etc/init.d/S50sshd",
)
INSTALL = {"reborn": "/usr/bin/reborn", "libpulse.so.0": "/usr/lib/reborn/libpulse.so.0",
           "soloist": "/usr/libexec/soloist"}


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as src:
        for block in iter(lambda: src.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def check(condition, message):
    if not condition:
        raise SystemExit(message)


def debug(folder, command, write=False):
    args = ["debugfs"] + (["-w"] if write else []) + ["-R", command, ROOT]
    return subprocess.run(args, cwd=folder, check=True, text=True, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, env={**os.environ, "LC_ALL": "C"}).stdout


def patch(folder):
    for name in REMOVE:
        check("Inode:" in debug(folder, "stat " + name), "Unexpected base image at " + name)
        debug(folder, "rm " + name, True)
    for src, target in INSTALL.items():
        debug(folder, "write " + src + " " + target, True)
        for field, value in (("uid", "0"), ("gid", "0"), ("mode", "0100755")):
            debug(folder, f"set_inode_field {target} {field} {value}", True)
        info = debug(folder, "stat " + target)
        check("Mode:  0755" in info and "User:     0" in info and "Group:     0" in info,
              "Wrong permissions for " + target)
        debug(folder, f"dump {target} verify-{src}")
        check(digest(folder / src) == digest(folder / ("verify-" + src)), "Readback failed")
    for name in REMOVE[:-1] + ABSENT:
        check("File not found" in debug(folder, "stat " + name), "Unexpected path " + name)
    check((folder / ROOT).stat().st_size == 536870912, "Root image size changed")
    subprocess.run(["e2fsck", "-fn", ROOT], cwd=folder, check=True)


def prepare(args):
    kit = Path(__file__).resolve().parent
    check(not args.output.exists(), "Choose a new output directory")
    for tool in ("debugfs", "e2fsck"):
        check(shutil.which(tool), "Install e2fsprogs and add /usr/sbin to PATH")
    check(digest(args.base) == ZIP_HASH, "Expected the unmodified baseline-322 first-install ZIP")
    expected = SOLOIST.get(digest(args.soloist))
    check(expected, "Unrecognized Soloist ARM32 build. Check the release notes before continuing.")
    hashes = {line[66:]: line[:64] for line in (kit / "SHA256SUMS").read_text().splitlines()}
    with tempfile.TemporaryDirectory(dir=args.output.parent) as tmp:
        work = Path(tmp)
        with zipfile.ZipFile(args.base) as base:
            for filename in FILES:
                with base.open(BASE + "/" + filename) as src, (work / filename).open("wb") as dst:
                    shutil.copyfileobj(src, dst)
        with tarfile.open(args.soloist, "r:gz") as archive:
            member = archive.getmember("soloist")
            check(member.isfile(), "Expected regular Soloist executable")
            with archive.extractfile(member) as src, (work / "soloist").open("wb") as dst:
                shutil.copyfileobj(src, dst)
        check(digest(work / "soloist") == expected, "Soloist checksum mismatch")
        for filename in ("reborn", "libpulse.so.0"):
            shutil.copyfile(kit / filename, work / filename)
            check(digest(work / filename) == hashes.get(filename), "Kit checksum mismatch")
        patch(work)
        result = work / "private"
        result.mkdir(mode=0o700)
        for filename in FILES:
            (work / filename).rename(result / filename)
        sums = "".join(f"{digest(result / name)}  {name}\n" for name in FILES)
        if args.ce_zip:
            name = "Y2Reborn-322-private.zip"
            with zipfile.ZipFile(result / name, "x", zipfile.ZIP_DEFLATED, compresslevel=1) as archive:
                for filename in FILES:
                    archive.write(result / filename, filename)
            sums += f"{digest(result / name)}  {name}\n"
        (result / "SHA256SUMS").write_text(sums)
        result.rename(args.output)
    print("Verified private upgrade created. Do not redistribute it. No device was flashed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path, help="original Y2Linux baseline-322 first-install.zip")
    parser.add_argument("soloist", type=Path, help="official Soloist ARM32 .tar.gz")
    parser.add_argument("output", type=Path, help="new folder for private use")
    parser.add_argument("--ce-zip", action="store_true",
                        help="also create a private ZIP for Updater CE offline package inspection")
    prepare(parser.parse_args())
