"""Verify the native build and check the executable in isolation."""
import os
import platform
import plistlib
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile


def check_jpeg(profile):
    # Cargo can build several copies for different feature sets. Check every
    # codec in this profile so a stale cache cannot mask a compiler fallback.
    caches = list((profile / "build").glob("turbojpeg-sys*/**/out/build/CMakeCache.txt"))
    if not caches:
        raise SystemExit(f"No bundled libjpeg-turbo build under {profile}")
    windows = sys.platform == "win32"
    driver = "clang-cl" if windows else "clang"
    # /usr/bin/clang can be a dispatcher. Compare against the selected
    # Xcode toolchain itself, which is also what CMake records on macOS.
    expected = (subprocess.check_output(["xcrun", "--find", driver], text=True).strip()
                if sys.platform == "darwin" else shutil.which(driver))
    if not expected:
        raise SystemExit(f"Missing native compiler: {driver}")
    required = {"CMAKE_BUILD_TYPE": "Release", "WITH_SIMD_INT": "1",
                "ENABLE_STATIC": "1", "ENABLE_SHARED": "0"}
    if windows:
        required.update(CMAKE_GENERATOR="Ninja", WITH_CRT_DLL="OFF")
    optimization = "/O2" if windows else "-O3"
    for cache in caches:
        settings = dict(re.findall(r"^(\w+):\w+=(.*)$", cache.read_text(encoding="utf-8"), re.M))
        compiler = settings.get("CMAKE_C_COMPILER", "")
        flags = settings.get("CMAKE_C_FLAGS", "").split()
        flags.extend(settings.get("CMAKE_C_FLAGS_RELEASE", "").split())
        # The codec uses Release even in a debug CLI. Verify the selected
        # tools and effective SIMD support, beyond the requested options.
        if not os.path.isfile(compiler) or not os.path.samefile(compiler, expected):
            raise SystemExit(f"{cache}: expected {expected}, found {compiler or 'no CMAKE_C_COMPILER'}")
        # clang-cl accepts /O2 and /clang:-O3 together. The forwarded flag
        # changes code generation even though /O2 is still in the cache.
        levels = {flag for flag in flags
                  if re.fullmatch(r"(?:/clang:)?[-/]O(?:[0-3dgsxz]|fast)?", flag)}
        if levels != {optimization}:
            raise SystemExit(f"{cache}: expected {optimization}, found {flags}")
        # A Rust CPU flag alone does not select the native codec's target.
        # A stale CMake cache must not silently mix two instruction sets.
        tier = os.environ.get("CPU_LEVEL")
        if tier and sys.platform != "darwin":
            march = ("/clang:" if windows else "") + f"-march=x86-64-{tier}"
            # The baseline uses the toolchain default. Also reject a
            # second flag that could override the requested level.
            targets = {flag for flag in flags
                       if flag.startswith(("-march=", "/clang:-march=", "/arch:", "-arch:"))}
            if targets != (set() if tier == "v1" else {march}):
                raise SystemExit(f"{cache}: expected x86-64-{tier}, found {flags}")
        for key, value in required.items():
            if settings.get(key) != value:
                raise SystemExit(f"{cache}: expected {key}={value}, found {settings.get(key)}")
        print(cache, compiler, *flags, "SIMD enabled, static JPEG")


def check_imports(binary):
    # A successful launch on a developer machine can hide runtime libraries
    # installed by an SDK. Check the actual machine type too, since a runner
    # can execute a different architecture through OS compatibility layers.
    if sys.platform == "win32":
        report = subprocess.check_output(
            ["llvm-readobj", "--file-headers", "--coff-imports", binary], text=True)
        if not re.search(r"^\s*Machine: IMAGE_FILE_MACHINE_AMD64\b", report, re.M):
            raise SystemExit("Expected an x86-64 Windows executable")
        imports = {s.lower() for s in re.findall(r"^\s*Name: (\S+)", report, re.M)}
        system = {
            "kernel32.dll", "ntdll.dll", "advapi32.dll", "bcrypt.dll", "bcryptprimitives.dll",
            "combase.dll", "dwmapi.dll", "gdi32.dll", "iphlpapi.dll", "ole32.dll", "oleaut32.dll",
            "propsys.dll", "shell32.dll", "user32.dll", "uxtheme.dll", "ws2_32.dll",
        }
        if binary.stem in {"cyberhand", "cyberhand-harness"}:
            # std::env::home_dir uses GetUserProfileDirectoryW to find the
            # default skill directory when USERPROFILE is unavailable.
            system.add("userenv.dll")
        if binary.stem == "cyberhand-harness":
            # Window composition, text input and device discovery are part
            # of the Windows desktop. Keep the CLI's import check narrower.
            system.update({"coremessaging.dll", "dcomp.dll", "imm32.dll",
                           "magnification.dll", "setupapi.dll"})
        unexpected = {s for s in imports - system if not s.startswith("api-ms-win-core-")}
    elif sys.platform == "darwin":
        # An ARM runner can execute an Intel binary under Rosetta. Never
        # publish a translated build under the Apple Silicon filename.
        arch = subprocess.check_output(["lipo", "-archs", binary], text=True).strip()
        if arch != platform.machine() or arch not in {"x86_64", "arm64"}:
            raise SystemExit(f"Unexpected Mach-O architecture {arch} for {platform.machine()}")
        report = subprocess.check_output(["otool", "-L", binary], text=True)
        lines = report.splitlines()[1:]
        if binary.suffix == ".dylib":
            # The first entry for a dylib is its own install name. No
            # other @rpath dependencies are allowed in a standalone build.
            if not lines or lines[0].strip().split(" (", 1)[0] != "@rpath/" + binary.name:
                raise SystemExit("Expected a relocatable CyberHand library install name")
            lines = lines[1:]
        imports = {line.strip().split(" (compatibility version", 1)[0]
                   for line in lines if line.strip()}
        unexpected = {path for path in imports
                      if not path.startswith(("/usr/lib/", "/System/Library/"))}
        if binary.stem == "cyberhand-harness":
            # The CLI and the two Harness entry points have different
            # link graphs. Check the installed binary, not the source plist.
            commands = subprocess.check_output(["otool", "-l", binary], text=True)
            section = re.search(r"sectname __info_plist\s+segname __TEXT\s+addr \S+"
                                r"\s+size (0x[\da-fA-F]+)\s+offset (\d+)", commands)
            if not section:
                raise SystemExit("Missing embedded Harness Info.plist")
            with binary.open("rb") as f:
                f.seek(int(section[2]))
                info = plistlib.loads(f.read(int(section[1], 16)).rstrip(b"\0"))
            if not info.get("NSMicrophoneUsageDescription"):
                raise SystemExit("Missing microphone usage description")
    else:
        report = subprocess.check_output(["readelf", "-h", "-dW", binary], text=True,
                                         env=dict(os.environ, LC_ALL="C"))
        if not re.search(r"^\s*Machine:\s+Advanced Micro Devices X86-64\s*$", report, re.M):
            raise SystemExit("Expected an x86-64 Linux executable")
        imports = set(re.findall(r"\(NEEDED\).*?\[(.*?)\]", report))
        unexpected = imports - {"libc.so.6", "libm.so.6", "libgcc_s.so.1", "libpthread.so.0",
                                "libdl.so.2", "librt.so.1", "ld-linux-x86-64.so.2"}
    if not imports or unexpected:
        raise SystemExit(f"Missing import report or unexpected runtime libraries: {sorted(unexpected)}")
    return imports


def check_executable(binary):
    if sys.platform == "win32":
        binary = binary.with_suffix(".exe")
    imports = check_imports(binary)

    with tempfile.TemporaryDirectory() as tmp:
        # Run the executable away from the build tree and other downloads.
        # Version output verifies that the installed program can load on
        # its own without a companion executable or installed service.
        cli = Path(tmp) / binary.name
        shutil.copy2(binary, cli)
        env = dict(os.environ, PATH="", CYBERHAND_HOME=str(Path(tmp) / "profile"))
        def run(*args):
            # Rust writes UTF-8 to a pipe even on a legacy Windows code page.
            return subprocess.check_output([cli, *args], encoding="utf-8", stderr=subprocess.STDOUT,
                                           env=env, cwd=tmp, timeout=15).strip()
        version = run("--version")
        print(binary.name, version, "system imports:", ", ".join(sorted(imports)))
        if binary.stem == "cyberhand-harness":
            # Help exits before initializing the tray or GPU.
            if "--background" not in run("--help"):
                raise SystemExit(f"Unexpected Harness help from {binary}")
        else:
            run("use", "--help")
            run("use", "daemon", "status")
        return version


def check_icon(icon):
    # Check every directory entry and bitmap header. Windows can silently
    # scale a different frame when the requested size is missing.
    data = icon.read_bytes()
    sizes = (16, 20, 24, 32, 40, 48, 64, 96, 128, 256)
    if not data.startswith(struct.pack("<HHH", 0, 1, len(sizes))):
        raise SystemExit("Invalid CyberHand.ico directory")
    offset = 6 + 16 * len(sizes)
    for i, size in enumerate(sizes):
        # The DIB holds a BGRA plane and a DWORD-aligned one-bit mask.
        # Only the directory encodes a 256-pixel dimension as zero.
        length = 40 + 4 * size * (size + (size + 31) // 32)
        entry = struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, length, offset)
        bitmap = struct.pack("<IiiHHI", 40, size, 2 * size, 1, 32, 0)
        if not data.startswith(entry, 6 + 16 * i) or not data.startswith(bitmap, offset):
            raise SystemExit(f"Invalid {size}px frame in CyberHand.ico")
        offset += length
    if len(data) != offset:
        raise SystemExit("Invalid CyberHand.ico length")
    print(icon, "verified 32-bit frames:", *sizes)


def package(tag, source=Path("target/release")):
    # Each stable download name corresponds to one supported target.
    # Reject any other host before staging files under those names.
    compiler = subprocess.check_output(["rustc", "-vV"], text=True)
    host = next(line.split()[1] for line in compiler.splitlines() if line.startswith("host:"))
    platform, extension = {
        "x86_64-pc-windows-msvc": ("windows-x64", ".exe"),
        "x86_64-unknown-linux-gnu": ("linux-x64", ""),
        "x86_64-apple-darwin": ("macos-x64", ""),
        "aarch64-apple-darwin": ("macos-arm64", ""),
    }[host]
    output = Path("target/dist").resolve()
    output.mkdir(parents=True, exist_ok=True)

    # An explicit Cargo target keeps build scripts and proc macros runnable
    # even when the hosted runner lacks the requested AVX-512 subsets.
    # The detector itself is compiled once per job for the baseline ISA.
    tier = os.environ.get("CPU_LEVEL", "v1")
    suffix = {"v1": "", "v2": "-v2", "v3": "-v3", "v4": "-v4"}[tier]
    if host.endswith("-apple-darwin"):
        # One native file per architecture. A v2+ suffix would imply a
        # selectable CPU level that the Mac installer never requests.
        if suffix:
            raise SystemExit("macOS builds have no x86-64 tier selector")
        supported = tier
    else:
        probe = Path("target") / ("cyberhand-cpu" + extension)
        check_imports(probe)
        supported = subprocess.check_output([probe], text=True).strip()
        if not re.fullmatch("v[1-4]", supported):
            raise SystemExit("Invalid CPU level")
        if tier == "v1":
            shutil.copy2(probe, output / f"cyberhand-cpu-{platform}{extension}")

    # Check the installed name used by the command and its aliases. The
    # release URL carries the version and the filename identifies the CPU.
    for program in ("cyberhand", "cyberhand-harness"):
        binary = source / (program + extension)
        # Loader warnings can accompany a successful exit and pollute every
        # invocation. Surface them alongside the version in a failed check.
        if tier <= supported:
            version = check_executable(binary)
            if version != f"{program} {tag.removeprefix('v')}":
                raise SystemExit(f"Unexpected binary version for {tag}: {version}")
        else:
            print(f"Static checks only for {tier} on {supported} runner:", check_imports(binary))
        asset = output / f"{program}-{platform}{suffix}{extension}"
        shutil.copy2(binary, asset)
        print(asset)


if __name__ == "__main__":
    if sys.argv[1] == "--check-cli":
        check_executable(Path(sys.argv[2]))
    elif sys.argv[1] == "--check-jpeg":
        check_jpeg(Path(sys.argv[2]))
    elif sys.argv[1] == "--check-icon":
        check_icon(Path(sys.argv[2]))
    else:
        package(sys.argv[1], *map(Path, sys.argv[2:]))
