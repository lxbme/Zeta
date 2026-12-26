"""Build target/Zeta-Windows/Zeta-Setup.exe with Python 3.11+, Rust, pnpm and Inno Setup 7.

Run from a Windows x64 developer shell. ISCC must be on PATH (or pass --iscc).
RIME_DIR can point at an extracted librime dist, otherwise 7z is required.
"""
import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import tomllib
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[2]
INSTALLER = ROOT / "apps/zeta-installer"
GUI = ROOT / "apps/zeta-gui"
OUT = ROOT / "target/Zeta-Windows"
CACHE = ROOT / "target/setup-cache"
ICE = "a324536f15d62f0f46315c4ee93f58d01d294342"
ICE_HASH = "e633e0209b36caf537da75dcb17d77e684af623a4347b0066b65fe2327c74fe5"
RIME_URL = "https://github.com/rime/librime/releases/download/1.18.0/rime-1.18.0-Windows-msvc-x64.7z"
RIME_HASH = "a10f0adabbe4aff889ce9555f9ebea9857d2ce565e25246efe9c9d878d3cbad7"


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def check_runtime(path):
    # Check the linked files, including third-party DLLs and --prebuilt inputs.
    tool = ["dumpbin", "/nologo", "/dependents"] if os.name == "nt" else ["objdump", "-p"]
    imports = subprocess.check_output([*tool, path])
    runtime = re.search(rb"\b(?:vcruntime|msvcp|msvcr|concrt|vcomp|vccorlib)\d\w*\.dll\b", imports, re.I)
    if runtime:
        raise ValueError(f"{path.name} requires {runtime.group().decode()}. Rebuild with a static CRT.")
    print(f"Checked {path.name}: no Visual C++ runtime imports")


def fetch(url, digest, local=None):
    path = local or CACHE / digest
    if not path.is_file() and local is None:
        with tempfile.NamedTemporaryFile(dir=CACHE, delete=False) as tmp:
            with urllib.request.urlopen(url, timeout=90) as source:
                shutil.copyfileobj(source, tmp)
        Path(tmp.name).replace(path)
    if sha256(path) != digest:
        if local is None:
            path.unlink()
        raise ValueError(f"Unexpected archive digest: {path}")
    return path


def stage_ice(archive, dest):
    with zipfile.ZipFile(archive) as files:
        for entry in files.infolist():
            parts = entry.filename.split("/")[1:]
            if entry.is_dir() or parts[0].startswith(".") or parts[0] in {
                "build", "others", "AGENTS.md", "README.md"
            }:
                continue
            target = dest.joinpath(*parts)
            target.parent.mkdir(parents=True, exist_ok=True)
            with files.open(entry) as src, target.open("wb") as dst:
                shutil.copyfileobj(src, dst)
    if not (dest / "rime_ice.schema.yaml").is_file():
        raise ValueError("Missing Rime Ice schema")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--iscc", default="ISCC.exe")
    parser.add_argument("--target", default="x86_64-pc-windows-msvc",
                        choices=["x86_64-pc-windows-msvc", "x86_64-pc-windows-gnu"])
    parser.add_argument("--ice", type=Path, help="Use a local, pinned Rime Ice ZIP")
    parser.add_argument("--prebuilt", action="store_true", help="Reuse release engine and GUI builds")
    args = parser.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    CACHE.mkdir(parents=True, exist_ok=True)
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    if tomllib.loads((INSTALLER / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"] != version:
        raise ValueError("Installer and workspace versions differ")
    if "RIME_DIR" not in os.environ:
        archive = fetch(RIME_URL, RIME_HASH)
        subprocess.run(["7z", "x", archive, f"-o{CACHE / RIME_HASH[:12]}", "-y"], check=True)
        os.environ["RIME_DIR"] = str(CACHE / RIME_HASH[:12] / "dist")
    rime = Path(os.environ["RIME_DIR"]).resolve()
    os.environ["RIME_DIR"] = str(rime)
    if "CARGO_TARGET_DIR" in os.environ:
        os.environ["CARGO_TARGET_DIR"] = str(Path(os.environ["CARGO_TARGET_DIR"]).resolve())
    ice = fetch(f"https://codeload.github.com/iDvel/rime-ice/zip/{ICE}", ICE_HASH, args.ice)
    build = ["cargo", "build", "--locked", "--release", "--target", args.target]
    if args.target.endswith("-msvc"):
        # Apply to all three workspaces, without changing host build tools or GNU builds.
        build += ["--config", f'target.{args.target}.rustflags=["-C", "target-feature=+crt-static"]']
    release = Path(args.target) / "release"
    setup_build = Path(os.environ.get("SETUP_BUILD", INSTALLER / "target")).resolve()
    setup_env = {**os.environ, "CARGO_TARGET_DIR": str(setup_build)}
    setup_env.pop("ZETA_SETUP_PAYLOAD", None)
    if not args.prebuilt:
        subprocess.run([*build, "-p", "zeta-daemon", "-p", "zeta-cli", "-p", "zeta-tsf"],
                       cwd=ROOT, check=True)
        pnpm = shutil.which("pnpm") or "pnpm"
        subprocess.run([pnpm, "install", "--frozen-lockfile"], cwd=GUI, check=True)
        subprocess.run([pnpm, "build"], cwd=GUI, check=True)
        subprocess.run([*build, "--features", "tauri/custom-protocol"], cwd=GUI / "src-tauri", check=True)
    subprocess.run([*build, "--bin", "zeta-host"], cwd=INSTALLER, env=setup_env, check=True)
    core = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / release
    gui = Path(os.environ.get("CARGO_TARGET_DIR", GUI / "src-tauri/target")) / release
    with tempfile.TemporaryDirectory(dir=CACHE) as tmp:
        stage = Path(tmp) / "stage"
        (stage / "tsf").mkdir(parents=True)
        for source in [core / "zeta-daemon.exe", core / "zeta-cli.exe", core / "zeta_tsf.dll",
                       gui / "zeta-gui.exe", setup_build / release / "zeta-host.exe"]:
            dest = (stage / "tsf" if source.suffix == ".dll" else stage) / source.name
            shutil.copyfile(source, dest)
            if args.target.endswith("-gnu"):
                subprocess.run(["x86_64-w64-mingw32-strip", dest], check=True)
        if (gui / "WebView2Loader.dll").exists():
            shutil.copyfile(gui / "WebView2Loader.dll", stage / "WebView2Loader.dll")
        shutil.copyfile(rime / "lib/rime.dll", stage / "rime.dll")
        for binary in stage.rglob("*"):
            if binary.suffix.lower() in {".exe", ".dll"}:
                check_runtime(binary)
        shutil.copyfile(ROOT / "LICENSE", stage / "LICENSE")
        stage_ice(ice, stage / "rime-data")

        def win(path):
            return str(path) if os.name == "nt" else "Z:" + str(path).replace("/", "\\")

        compiler = [args.iscc] if os.name == "nt" else ["wine", args.iscc]
        subprocess.run([*compiler, "--quiet", f"--define=Version={version}",
                        f"--define=Stage={win(stage)}", f"--define=TsfId={sha256(stage / 'tsf/zeta_tsf.dll')}",
                        f"--output-dir={win(tmp)}", win(INSTALLER / "setup.iss")], check=True)
        payload = Path(tmp) / "Zeta-Deploy.exe"
        check_runtime(payload)
        setup_env["ZETA_SETUP_PAYLOAD"] = str(payload)
        subprocess.run([*build, "--bin", "zeta-setup"], cwd=INSTALLER, env=setup_env, check=True)
        setup = setup_build / release / "zeta-setup.exe"
        check_runtime(setup)
        exe = OUT / "Zeta-Setup.exe"
        shutil.copyfile(setup, exe)
        print(f"{sha256(exe)}  {exe}")


if __name__ == "__main__":
    main()
