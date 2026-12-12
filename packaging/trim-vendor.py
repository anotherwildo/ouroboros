#!/usr/bin/env python3
"""Shrink a `cargo vendor` directory for a Linux build: crates that are only
used on other platforms (Windows, macOS, Android...) are emptied, keeping
just their Cargo.toml so Cargo can still resolve the lock file.

    trim-vendor.py <workspace dir> <vendor dir>
"""
import json, os, shutil, subprocess, sys

ws, vend = sys.argv[1], sys.argv[2]
out = subprocess.run(
    ["cargo", "tree", "--offline", "--workspace", "--target", "x86_64-unknown-linux-gnu",
     "-e", "normal,build", "--prefix", "none", "--format", "{p}"],
    cwd=ws, capture_output=True, text=True, check=True).stdout
needed = set()
for line in out.splitlines():
    parts = line.split()
    if len(parts) >= 2:
        needed.add((parts[0], parts[1].lstrip("v")))

saved = 0
for d in sorted(os.listdir(vend)):
    path = os.path.join(vend, d)
    toml = os.path.join(path, "Cargo.toml")
    if not os.path.isfile(toml):
        continue
    name = version = None
    in_pkg = False
    for line in open(toml, encoding="utf-8"):
        s = line.strip()
        if s.startswith("["):
            in_pkg = s == "[package]"
        elif in_pkg and s.startswith("name") and name is None:
            name = s.split("=", 1)[1].strip().strip('"')
        elif in_pkg and s.startswith("version") and version is None:
            version = s.split("=", 1)[1].strip().strip('"')
    if (name, version) in needed:
        continue
    for entry in os.listdir(path):
        if entry in ("Cargo.toml", ".cargo-checksum.json"):
            continue
        p = os.path.join(path, entry)
        saved += sum(os.path.getsize(os.path.join(r, f)) for r, _, fs in os.walk(p) for f in fs) if os.path.isdir(p) else os.path.getsize(p)
        shutil.rmtree(p) if os.path.isdir(p) else os.remove(p)
    os.makedirs(os.path.join(path, "src"), exist_ok=True)
    open(os.path.join(path, "src", "lib.rs"), "w").close()
    ck = os.path.join(path, ".cargo-checksum.json")
    data = json.load(open(ck))
    data["files"] = {}
    json.dump(data, open(ck, "w"))
print(f"trimmed {saved / 1e6:.0f} MB of crates not used on Linux")
