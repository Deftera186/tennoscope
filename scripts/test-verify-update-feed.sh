#!/bin/sh
set -eu
script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
exec python3 - "$script_dir/verify-update-feed.sh" <<'PY'
import base64
import hashlib
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from nacl.signing import SigningKey


STABLE = "v0.12.0"
RC = "v0.12.0-rc.1"
BOTH = ("latest.json", "latest-beta.json")
BETA = ("latest-beta.json",)
ORIGIN = "https://github.com/Deftera186/tennoscope/releases/download"
LINUX = "linux-x86_64"
WINDOWS = "windows-x86_64"
FILES = {LINUX: "TennoScope_0.12.0_amd64.AppImage", WINDOWS: "TennoScope_0.12.0_x64-setup.exe"}
KEY_ID = bytes(range(8))


def b64(data):
    return base64.b64encode(data).decode("ascii")


def signature(key, data, comment):
    payload_sig = key.sign(hashlib.blake2b(data).digest()).signature
    global_sig = key.sign(payload_sig + comment.encode()).signature
    packet = b64(b"ED" + KEY_ID + payload_sig)
    return b64(f"untrusted comment: fixture\n{packet}\ntrusted comment: {comment}\n{b64(global_sig)}\n".encode())


def tests(root):
    artifacts = root / "artifacts"
    conf = root / "tauri.conf.json"
    key = SigningKey.generate()

    def set_pubkey(signer):
        packet = b64(b"Ed" + KEY_ID + bytes(signer.verify_key))
        armored = b64(f"untrusted comment: fixture public key\n{packet}\n".encode())
        conf.write_text(json.dumps({"plugins": {"updater": {"pubkey": armored}}}))

    set_pubkey(key)
    signatures = {}
    for platform, name in FILES.items():
        path = artifacts / platform / name
        path.parent.mkdir(parents=True)
        data = ("fixture for " + platform).encode()
        path.write_bytes(data)
        signatures[platform] = signature(key, data, f"timestamp:1\tfile:{name}")

    def feed(tag=STABLE):
        return {
            "version": tag[1:],
            "pub_date": "2026-09-22T00:00:00Z",
            "notes": "",
            "platforms": {
                platform: {"signature": signatures[platform], "url": f"{ORIGIN}/{tag}/{name}"}
                for platform, name in FILES.items()
            },
        }

    def check(label, doc, *, ok=False, tag=STABLE, names=BOTH, expect=None):
        with TemporaryDirectory(dir=root) as feeds:
            for name in names:
                (Path(feeds) / name).write_text(json.dumps(doc))
            args = ["sh", sys.argv[1], "--feeds", feeds, "--artifacts", artifacts, "--tauri-conf", conf]
            if tag is not None:
                args.extend(("--tag", tag))
            if expect:
                args.extend(("--expect", expect))
            result = subprocess.run(args, capture_output=True, text=True)
        if (result.returncode == 0) != ok:
            sys.exit(f"FAIL: {label} (exit {result.returncode})\n{result.stdout}{result.stderr}")

    check("stable", feed(), ok=True, expect="stable")
    check("RC", feed(RC), tag=RC, names=BETA, ok=True, expect="beta")
    check("missing independent tag", feed(), tag=None)
    check("stable missing latest.json", feed(), names=BETA)
    check("stable missing latest-beta.json", feed(), names=("latest.json",))
    check("RC published as stable", feed(RC), tag=RC)
    check("beta channel requested for stable tag", feed(), names=BETA, expect="beta")
    check("stable channel requested for RC tag", feed(RC), tag=RC, expect="stable")
    for tag in ("v0.12.0-rc.01", "v0.12.0-rc..1", "v0.12.0-rc."):
        check("malformed prerelease: " + tag, feed(tag), tag=tag, names=BETA)

    doc = feed()
    doc["version"] = "0.12.1"
    check("version differs from caller tag", doc)
    for label, url in (
        ("foreign host", f"https://example.com/Deftera186/tennoscope/releases/download/{STABLE}/{FILES[LINUX]}"),
        ("wrong repository", f"https://github.com/other/tennoscope/releases/download/{STABLE}/{FILES[LINUX]}"),
        ("wrong URL tag", f"{ORIGIN}/v0.11.0/{FILES[LINUX]}"),
    ):
        doc = feed()
        doc["platforms"][LINUX]["url"] = url
        check(label, doc)

    doc = feed()
    del doc["platforms"][WINDOWS]
    check("missing Windows installer", doc)
    doc = feed()
    platforms = doc["platforms"]
    platforms[LINUX], platforms[WINDOWS] = platforms[WINDOWS], platforms[LINUX]
    check("swapped platform entries", doc)
    doc = feed()
    doc["platforms"]["darwin-x86_64"] = doc["platforms"][LINUX]
    check("unexpected platform", doc)

    set_pubkey(SigningKey.generate())  # Same key ID, different public key.
    check("wrong signing key", feed())
    set_pubkey(key)
    windows_path = artifacts / WINDOWS / FILES[WINDOWS]
    original = windows_path.read_bytes()
    windows_path.write_bytes(original + b"x")
    check("changed installer bytes", feed())
    windows_path.write_bytes(original)

    for label, index, line in (
        ("changed global signature", 3, b64(bytes(64))),
        ("changed trusted comment", 2, f"trusted comment: timestamp:2\tfile:{FILES[WINDOWS]}"),
    ):
        doc = feed()
        lines = base64.b64decode(signatures[WINDOWS]).decode().splitlines()
        lines[index] = line
        doc["platforms"][WINDOWS]["signature"] = b64(("\n".join(lines) + "\n").encode())
        check(label, doc)

    for comment in (f"timestamp:1\tfile:{FILES[WINDOWS]}.old", f"timestamp:1\tnotfile:{FILES[WINDOWS]}",
                    f"file:{FILES[WINDOWS]}\tfile:other.exe"):
        doc = feed()
        doc["platforms"][WINDOWS]["signature"] = signature(key, original, comment)
        check("signed comment without a unique exact filename: " + comment, doc)

    wrong_name = "TennoScope_0.12.0-rc.1_x64-setup.exe"
    renamed = windows_path.with_name(wrong_name)
    windows_path.rename(renamed)
    doc = feed(RC)
    doc["platforms"][WINDOWS] = {"url": f"{ORIGIN}/{RC}/{wrong_name}",
                                 "signature": signature(key, original, f"timestamp:1\tfile:{wrong_name}")}
    check("RC suffix in signed artifact name", doc, tag=RC, names=BETA)
    renamed.rename(windows_path)

    duplicate = artifacts / LINUX / FILES[WINDOWS]
    duplicate.write_bytes(original)
    check("duplicate local installer", feed())


with TemporaryDirectory(prefix="tennoscope-verify-") as temp_dir:
    tests(Path(temp_dir))
print("feed verification fixtures passed")
PY
