#!/usr/bin/env python3
"""Builds the translation kit archives of a mod: fallen-translate for six targets plus the mod's project.json, the fonts
and icon it names (copied from the mod's resources at pack time), the interface texts and a README.

    python3 package.py <mod>/docs/translation-kit/project.json [--only linux-x64] [--unpacked DIR]

Paths in the "package" section of project.json are relative to that file; the archives go to its "output" folder.

Linux and Windows link through cargo zigbuild. macOS links through zig cc with an explicit 11.0 target: cargo zigbuild
links darwin for zig's default macOS 15 and ignores MACOSX_DEPLOYMENT_TARGET.
"""

import argparse
import json
import os
import shutil
import stat
import subprocess
import sys
import urllib.request
import zipfile
from pathlib import Path

CRATE = Path(__file__).resolve().parent
BINARY = "fallen-translate"
# (name, Rust target, executable suffix)
TARGETS = [
    ("windows-x64", "x86_64-pc-windows-gnu", ".exe"),
    ("windows-arm64", "aarch64-pc-windows-gnullvm", ".exe"),
    ("macos-x64", "x86_64-apple-darwin", ""),
    ("macos-arm64", "aarch64-apple-darwin", ""),
    ("linux-x64", "x86_64-unknown-linux-musl", ""),
    ("linux-arm64", "aarch64-unknown-linux-musl", ""),
]
# Fixed entry time keeps an archive byte-identical between runs of the same build.
STAMP = (2026, 1, 1, 0, 0, 0)


def build(target):
    environment = dict(os.environ)
    command = ["cargo", "zigbuild", "--release", "--target", target]
    if target.endswith("apple-darwin"):
        arch = target.split("-")[0]
        wrapper = CRATE / "target" / f"zig-cc-{arch}-macos.sh"
        wrapper.parent.mkdir(parents=True, exist_ok=True)
        # cc-rs adds --target=<arch>-apple-macosx, which zig cannot parse; the wrapper's own -target replaces it.
        wrapper.write_text(f'#!/bin/sh\nfor arg do\n  shift\n  case "$arg" in --target=*) ;; *) set -- "$@" "$arg" ;; esac\ndone\nexec zig cc -target {arch}-macos.11.0-none "$@"\n')
        wrapper.chmod(0o755)
        variable = target.upper().replace("-", "_")
        environment[f"CARGO_TARGET_{variable}_LINKER"] = str(wrapper)
        environment[f"CC_{target.replace('-', '_')}"] = str(wrapper)
        environment[f"AR_{target.replace('-', '_')}"] = "llvm-ar" if shutil.which("llvm-ar") else "ar"
        command = ["cargo", "build", "--release", "--target", target]
    subprocess.run(command, cwd=CRATE, env=environment, check=True)
    return CRATE / "target" / target / "release"


def font_files(project, base, cache):
    """Kit path -> bytes of every font file and bitmap sheet the project declares."""
    files = {}
    sources = project["package"]["fonts"]
    for font_id, font in project["fonts"].items():
        source = sources[font_id]
        if source.startswith("https://"):
            cached = cache / Path(source).name
            if not cached.exists():
                cache.mkdir(parents=True, exist_ok=True)
                with urllib.request.urlopen(source) as response:
                    cached.write_bytes(response.read())
            files[font["file"]] = cached.read_bytes()
            continue
        provider_path = base / source
        files[font["file"]] = provider_path.read_bytes()
        # <resources>/assets/<namespace>/font/<name>.json; sheets are <namespace>:<path> under textures.
        resources = provider_path.parents[3]
        for provider in json.loads(provider_path.read_text(encoding="utf-8"))["providers"]:
            if provider["type"] != "bitmap":
                continue
            namespace, path = provider["file"].split(":", 1)
            sheet = resources / "assets" / namespace / "textures" / path
            files[str(Path(font["file"]).parent / Path(path).name)] = sheet.read_bytes()
    return files


def kit_files(project, project_path, cache):
    """Kit path -> bytes of everything but the binary."""
    base = project_path.parent
    files = {"project.json": project_path.read_bytes(), project["icon"]: (base / project["package"]["icon"]).read_bytes()}
    files.update(font_files(project, base, cache))
    for ui in sorted((CRATE / "ui").glob("*.json")):
        files[f"ui/{ui.name}"] = ui.read_bytes()
    return files


def readme(project, binary):
    text = (CRATE / "README.txt").read_text(encoding="utf-8")
    values = {"name_en": project["name"]["en"], "name_ru": project["name"].get("ru", project["name"]["en"]), "binary": binary, "work_folder": project["workFolder"]}
    for name, value in values.items():
        text = text.replace("{" + name + "}", value)
    # Notepad on older Windows shows a bare LF file as one line.
    return text.replace("\n", "\r\n").encode("utf-8")


def write_archive(path, folder, files, binary_name):
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        for name in sorted(files):
            entry = zipfile.ZipInfo(f"{folder}/{name}", STAMP)
            # Unix mode in the high half; macOS and Linux unzip restore the executable bit from it.
            entry.create_system = 3
            entry.external_attr = ((0o755 if name == binary_name else 0o644) | stat.S_IFREG) << 16
            entry.compress_type = zipfile.ZIP_DEFLATED
            archive.writestr(entry, files[name])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("project", help="the mod's project.json")
    parser.add_argument("--only", action="append", help="target name like linux-x64; repeatable")
    parser.add_argument("--unpacked", help="also write the kit of the first target unzipped into this folder")
    arguments = parser.parse_args()
    project_path = Path(arguments.project).resolve()
    project = json.loads(project_path.read_text(encoding="utf-8"))
    output = project_path.parent / project["package"]["output"]
    common = kit_files(project, project_path, output / ".cache")
    folder = project["package"]["archive"]
    output.mkdir(parents=True, exist_ok=True)
    targets = [target for target in TARGETS if not arguments.only or target[0] in arguments.only]
    for index, (name, target, suffix) in enumerate(targets):
        binary_name = BINARY + suffix
        files = dict(common)
        files[binary_name] = (build(target) / binary_name).read_bytes()
        files["README.txt"] = readme(project, binary_name)
        archive = output / f"{folder}-{name}.zip"
        write_archive(archive, folder, files, binary_name)
        print(f"{archive}: {archive.stat().st_size} bytes")
        if arguments.unpacked and index == 0:
            unpacked = Path(arguments.unpacked)
            for path, content in files.items():
                (unpacked / path).parent.mkdir(parents=True, exist_ok=True)
                # A kit started from this folder may still run; its binary can be replaced but not rewritten.
                (unpacked / path).unlink(missing_ok=True)
                (unpacked / path).write_bytes(content)
            (unpacked / binary_name).chmod(0o755)


if __name__ == "__main__":
    sys.exit(main())
