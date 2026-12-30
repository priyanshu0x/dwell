#!/usr/bin/env python3
"""Build the unsigned Dwell upload for Partner Center, then unpack and verify it."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tempfile
from xml.etree import ElementTree as ET
import zipfile


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
TARGET = "x86_64-pc-windows-gnu"
FEATURE = "microsoft-store"
VERSION = (HERE / "version.txt").read_text().strip() + ".0"
LOGO = ROOT / "ui/icons/app.png"
FONTS = ROOT / "ui/fonts"
CARGO = ["--locked", "--release", "--target", TARGET, "--features", FEATURE]


def run(*args, cwd=ROOT, env=None):
    subprocess.run(args, check=True, cwd=cwd, env=env)


def check(ok, message):
    if not ok:
        raise ValueError(message)


def template(filename):
    return (HERE / filename).read_text().replace("@VERSION@", VERSION).replace("@NUMBERS@", VERSION.replace(".", ","))


def build(work, payload):
    # Include an app icon, product version and explicit per-monitor DPI support.
    run("magick", LOGO, "-define", "icon:auto-resize=256,128,64,48,32,24,16", work / "Dwell.ico")
    shutil.copy(HERE / "Dwell.exe.manifest", work)
    (work / "Dwell.rc").write_text(template("Dwell.rc"))
    resource = work / "Dwell.o"
    run("x86_64-w64-mingw32-windres", "--preprocessor=cat", "-J", "rc", "-O", "coff",
        "Dwell.rc", resource, cwd=work)

    env = os.environ.copy()
    target_dir = Path(env.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    env["CARGO_TARGET_DIR"] = str(target_dir)
    # Keep local user and build paths out of panic messages in the distributed app.
    flags = [f"--remap-path-prefix={p}={alias}" for p, alias in
             [(Path.home(), "user"), (ROOT, "dwell"), (target_dir, "build")]]
    env.pop("RUSTFLAGS", None)
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    run("cargo", "build", *CARGO, "--bin", "dwell-startup", env=env)
    run("cargo", "rustc", *CARGO, "--bin", "dwell", "--", "-C", f"link-arg={resource}", env=env)
    output = target_dir / TARGET / "release"
    shutil.copyfile(output / "dwell.exe", payload / "Dwell.exe")
    shutil.copyfile(output / "dwell-startup.exe", payload / "DwellStartup.exe")


def notices(payload):
    dest = payload / "Licenses"
    dest.mkdir()
    shutil.copyfile(ROOT / "LICENSE", dest / "Dwell.txt")
    for file in FONTS.glob("*.txt"):
        shutil.copy(file, dest)
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1",
        "--locked", "--filter-platform", TARGET, "--features", FEATURE], cwd=ROOT))
    slint = next(p for p in metadata["packages"] if p["name"] == "slint")
    licenses = Path(slint["manifest_path"]).parent / "LICENSES"
    # cargo-about does not recognize the toolkit's custom LicenseRef file.
    license_file = licenses / "LicenseRef-Slint-Royalty-free-2.0.md"
    shutil.copyfile(license_file, dest / "Slint.txt")
    run("cargo", "about", "generate", "--locked", "--features", FEATURE, "-c", HERE / "about.toml",
        "-o", dest / "ThirdPartyNotices.txt", HERE / "notices.hbs")
    check((dest / "ThirdPartyNotices.txt").stat().st_size > 10000, "Missing third party notices")


def logo(path, side):
    run("magick", LOGO, "-resize", f"{side}x{side}", "-strip", "-depth", "8", "PNG32:" + str(path))
    check(struct.unpack(">II", path.read_bytes()[16:24]) == (side, side), "Incorrect icon size")


def check_executable(path):
    data = path.read_bytes()
    check(data[:2] == b"MZ", f"{path.name} not executable")
    offset = struct.unpack_from("<I", data, 60)[0]
    check(data[offset:offset + 6] == b"PE\0\0\x64\x86", f"{path.name} is not x64")
    subsystem = struct.unpack_from("<H", data, offset + 24 + 68)[0]
    check(subsystem == 2, f"{path.name} must be a GUI application")
    for marker in (b"DWELL_TEST_HEADLESS", b"DWELL_TEST_MEDIA", b"DWELL_TEST_SIGNING_KEY",
                   b"passkey_404_login"):
        check(marker not in data, f"Unexpected {marker!r} in {path.name}")
    if path.name == "Dwell.exe":
        check(b"ms-windows-store://downloadsandupdates" in data, "Wrong release channel")
        check(b"asInvoker" in data, "Missing executable manifest")


def validate(msix, package, payload, work):
    unpacked = work / "unpacked"
    # This is the unsigned upload. Partner Center signs the published package.
    run(msix, "unpack", "-ss", "-p", package, "-d", unpacked)
    expected = {f.relative_to(payload).as_posix() for f in payload.rglob("*") if f.is_file()}
    with zipfile.ZipFile(package) as archive:
        check(archive.testzip() is None, "Bad zip entry")
        names = archive.namelist()
        check(len(set(names)) == len(names), "Duplicate file")
        check(set(names) == expected | {"[Content_Types].xml", "AppxBlockMap.xml"}, "Unexpected content")
        manifest = ET.fromstring(archive.read("AppxManifest.xml"))
        check(manifest.find("{*}Identity").get("Version") == VERSION, "Wrong package version")
        block_map = ET.fromstring(archive.read("AppxBlockMap.xml"))
        mapped = set()
        for item in block_map.findall("{*}File"):
            name = item.get("Name").replace("\\", "/")
            check(name in expected and name not in mapped, f"Unexpected block entry {name}")
            mapped.add(name)
            data = (payload / name).read_bytes()
            check((unpacked / name).read_bytes() == data, f"Unpack mismatch {name}")
            check(len(data) == int(item.get("Size")), f"Incorrect file size {name}")
            hashes = [base64.b64encode(hashlib.sha256(data[i:i+65536]).digest()).decode()
                      for i in range(0, len(data), 65536)]
            check(hashes == [block.get("Hash") for block in item.findall("{*}Block")],
                  f"Block hash mismatch {name}")
        check(mapped == expected, "Incomplete block map")
    print(f"Validated {len(expected)} packaged files")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT / "target/microsoft-store")
    parser.add_argument("--makemsix", default=os.environ.get("MAKEMSIX", "makemsix"))
    args = parser.parse_args()
    check(re.fullmatch(r"[1-9][0-9]*\.[0-9]+\.[0-9]+\.0", VERSION)
          and all(int(v) <= 65535 for v in VERSION.split(".")), "Bad Store version")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="dwell-msix-", dir=out) as directory:
        work = Path(directory)
        payload = work / "payload"
        assets = payload / "Assets"
        assets.mkdir(parents=True)
        build(work, payload)
        for path in payload.glob("*.exe"):
            check_executable(path)
        (payload / "AppxManifest.xml").write_text(template("AppxManifest.xml"))
        shutil.copyfile(FONTS / "InterTight-Regular.ttf", assets / "InterTight-Regular.ttf")
        shutil.copyfile(ROOT / "PRIVACY.md", payload / "Privacy.txt")
        notices(payload)
        for name, side in [("StoreLogo", 50), ("Square44x44Logo", 44), ("Square150x150Logo", 150)]:
            logo(assets / (name + ".png"), side)
        logo(work / "StoreLogo-1080.png", 1080)
        package = work / f"Dwell-{VERSION}-x64.msix"
        run(args.makemsix, "pack", "-d", payload, "-p", package)
        validate(args.makemsix, package, payload, work)
        checksum = hashlib.sha256(package.read_bytes()).hexdigest()
        (out / (package.name + ".sha256")).write_text(f"{checksum}  {package.name}\n")
        for item in (package, work / "StoreLogo-1080.png"):
            item.replace(out / item.name)
        print(out / package.name, checksum)


if __name__ == "__main__":
    main()
