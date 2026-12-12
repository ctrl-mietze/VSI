"""Rebuild the APK interpreter with rustup and an Android NDK (API 21+)."""
from pathlib import Path
import argparse
import os
import platform
import shutil
import subprocess

targets = {
    "arm64-v8a": ("aarch64-linux-android", "aarch64-linux-android"),
    "armeabi-v7a": ("armv7-linux-androideabi", "armv7a-linux-androideabi"),
    "x86_64": ("x86_64-linux-android", "x86_64-linux-android"),
    "x86": ("i686-linux-android", "i686-linux-android"),
}
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("abis", nargs="*", default=list(targets))
args = parser.parse_args()
root = Path(__file__).resolve().parent
ndk = Path(os.environ["ANDROID_NDK_HOME"])
host = {"Windows": "windows-x86_64", "Linux": "linux-x86_64", "Darwin": "darwin-x86_64"}[platform.system()]
clang = ndk / "toolchains/llvm/prebuilt" / host / "bin" / ("clang.exe" if os.name == "nt" else "clang")
target_dir = Path(os.environ.get("CARGO_TARGET_DIR", root / "target")).resolve()
for abi in args.abis:
    target, linker_target = targets[abi]
    key = "CARGO_TARGET_" + target.upper().replace("-", "_")
    env = dict(os.environ, CARGO_TARGET_DIR=str(target_dir))
    env[key + "_LINKER"] = str(clang)
    env[key + "_RUSTFLAGS"] = "-C link-arg=--target=" + linker_target + "21 -C link-arg=-Wl,-z,max-page-size=16384"
    subprocess.run(["rustup", "target", "add", target], cwd=root, env=env, check=True)
    subprocess.run(["cargo", "build", "--locked", "--release", "--target", target], cwd=root, env=env, check=True)
    dest = root.parent / "app/src/main/jniLibs" / abi
    dest.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(target_dir / target / "release/libvsi_runner.so", dest / "libvsi_runner.so")
