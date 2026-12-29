"""Collect license files from the locked crates used by the Linux build."""
import json
from pathlib import Path
import subprocess

# A crate which declares a license but ships no copy of it, and the crate
# from the same repository whose copy applies.
BORROWED = {"turbojpeg-sys": "turbojpeg"}

metadata = json.loads(subprocess.check_output([
    "cargo", "metadata", "--locked", "--offline", "--format-version", "1",
    "--filter-platform", "x86_64-unknown-linux-gnu",
]))
roots = {package["name"]: Path(package["manifest_path"]).parent for package in metadata["packages"]}
print("Venus Control's camera core is built from these Rust crates. It uses the")
print("system's libjpeg-turbo and libcurl, which carry their own notices.")
for package in metadata["packages"]:
    if package["source"] is None:
        continue
    root = roots[BORROWED.get(package["name"], package["name"])]
    licenses = sorted(p for p in root.glob("LICENSE*") if p.is_file()) + sorted(root.glob("UNLICENSE*"))
    if not licenses:
        raise RuntimeError(f"Check license files for {package['name']}")
    print(f"\n{'=' * 72}\n{package['name']} {package['version']}  ({package['license']})")
    for notice in licenses + sorted(root.glob("NOTICE*")):
        print(f"\n{notice.name}\n{notice.read_text()}")
