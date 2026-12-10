#!/bin/sh
# --tag comes from the release ref, never from the feed being verified.
exec python3 - "$@" <<'PY'
import argparse
import base64
import datetime
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory


RELEASES = "https://github.com/Deftera186/tennoscope/releases/download"
NUMBER = r"(?:0|[1-9][0-9]*)"
TAG = re.compile(rf"v({NUMBER}\.{NUMBER}\.{NUMBER})(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?")


def unique_fields(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError(f"duplicate JSON field {key!r}")
        obj[key] = value
    return obj


def read_json(path):
    with path.open(encoding="utf-8") as handle:
        try:
            return json.load(handle, object_pairs_hook=unique_fields)
        except ValueError as exc:
            raise ValueError(f"{path}: {exc}") from exc


def walk_error(exc):
    raise exc


def release_artifacts(directory, names):
    paths = {}
    for root, _, files in os.walk(directory, onerror=walk_error):
        for name in files:
            if not name.endswith((".AppImage", "-setup.exe")):
                continue
            path = Path(root) / name
            if name not in names or path.is_symlink() or not path.is_file():
                raise ValueError(f"unexpected updater artifact: {path}")
            if name in paths:
                raise ValueError(f"duplicate updater artifacts: {paths[name]} and {path}")
            paths[name] = path
    for name in names:
        if name not in paths:
            raise ValueError(f"missing updater artifact: {name}")
    return paths


def verify_signature(blob, artifact, public_key, sig_file):
    armor = base64.b64decode(blob, validate=True)
    lines = armor.splitlines()
    if (len(lines) != 4 or b"\x00" in armor or not lines[0].startswith(b"untrusted comment: ")
            or not lines[2].startswith(b"trusted comment: ")
            or len(base64.b64decode(lines[1], validate=True)) != 74
            or len(base64.b64decode(lines[3], validate=True)) != 64):
        raise ValueError(f"{artifact.name}: malformed minisign signature")
    sig_file.write_bytes(armor)
    # -H requires prehashed ED; -Q returns the comment only after both signatures verify.
    result = subprocess.run(["minisign", "-V", "-H", "-Q", "-p", public_key, "-x", sig_file, "-m", artifact],
                            stdout=subprocess.PIPE)
    if result.returncode:
        raise ValueError(f"{artifact.name}: minisign verification failed")
    fields = result.stdout.rstrip(b"\r\n").split(b"\t")
    if [field for field in fields if field.startswith(b"file:")] != [b"file:" + artifact.name.encode("ascii")]:
        raise ValueError(f"{artifact.name}: trusted comment does not name this file exactly once")


def verify(args):
    match = TAG.fullmatch(args.tag)
    if not match:
        raise ValueError(f"invalid release tag: {args.tag!r}")
    workspace, prerelease = match.groups()
    if prerelease and any(len(part) > 1 and part.startswith("0") and part.isdigit() for part in prerelease.split(".")):
        raise ValueError(f"invalid numeric prerelease identifier: {prerelease!r}")
    channel = "beta" if prerelease else "stable"
    if args.expect and args.expect != channel:
        raise ValueError(f"--expect {args.expect} conflicts with {channel} tag {args.tag}")
    feeds = ["latest-beta.json"] if prerelease else ["latest-beta.json", "latest.json"]
    found = sorted(path.name for path in args.feeds.iterdir() if path.suffix == ".json")
    if found != feeds:
        raise ValueError(f"{channel} needs {feeds}, found {found}")
    feed = read_json(args.feeds / feeds[0])
    if not prerelease and read_json(args.feeds / "latest.json") != feed:
        raise ValueError("latest.json and latest-beta.json disagree for a stable release")
    if not isinstance(feed, dict) or feed.get("version") != args.tag[1:]:
        raise ValueError(f"expected feed version {args.tag[1:]!r}")
    date = feed.get("pub_date", "")
    if not isinstance(date, str) or not re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt][0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:[Zz]|[+-][0-9]{2}:[0-9]{2})", date):
        raise ValueError(f"invalid RFC 3339 pub_date: {date!r}")
    datetime.datetime.fromisoformat(date.upper().replace("Z", "+00:00"))

    assets = {"linux-x86_64": f"TennoScope_{workspace}_amd64.AppImage",
              "windows-x86_64": f"TennoScope_{workspace}_x64-setup.exe"}
    platforms = feed.get("platforms")
    if not isinstance(platforms, dict) or platforms.keys() != assets.keys():
        raise ValueError(f"expected platforms {sorted(assets)}")
    paths = release_artifacts(args.artifacts, assets.values())
    conf = read_json(args.tauri_conf)
    with TemporaryDirectory(prefix="tennoscope-minisign-") as temp_dir:
        public_key = Path(temp_dir) / "updater.pub"
        public_key.write_bytes(base64.b64decode(conf["plugins"]["updater"]["pubkey"], validate=True))
        sig_file = Path(temp_dir) / "updater.minisig"
        for platform, name in assets.items():
            entry = platforms[platform]
            expected_url = f"{RELEASES}/{args.tag}/{name}"
            if not isinstance(entry, dict) or entry.get("url") != expected_url:
                raise ValueError(f"{platform}: expected URL {expected_url}")
            verify_signature(entry["signature"], paths[name], public_key, sig_file)


parser = argparse.ArgumentParser(description="Verify updater feeds and local payloads for a release tag.")
parser.add_argument("--tag", required=True, help="independently trusted vX.Y.Z[-prerelease] release tag")
parser.add_argument("--feeds", required=True, type=Path)
parser.add_argument("--artifacts", required=True, type=Path)
parser.add_argument("--tauri-conf", required=True, type=Path)
parser.add_argument("--expect", choices=("stable", "beta"))
try:
    verify(parser.parse_args())
except (ValueError, KeyError, TypeError, OSError) as exc:
    sys.exit(f"feed verification failed: {exc}")
print("feed verification passed")
PY
