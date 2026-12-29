"""Package only a verified desktop library and its public C surface.

Build the release library first. Run from the source tree and pass the
profile directory and a new zip path. No executable is published or run
outside this process. Use only with your own, trusted build.
"""
import argparse
import ctypes
import os
from pathlib import Path
import re
import subprocess
import sys
from zipfile import ZIP_DEFLATED, ZipFile

source = Path(__file__).resolve().parent
repo = source.parents[1]
sys.path.insert(0, str(repo / ".github/scripts"))
from package import check_imports


def verify(lib):
    header = (source / "include/cyberhand.h").read_text(encoding="utf-8")
    major = int(re.search(r"#define CH_ABI_VERSION (\d+)u", header).group(1))
    declarations = set(re.findall(r"\b(ch_[a-z_]+)\(", header))
    print("System imports", sorted(check_imports(lib)))
    if os.name == "nt":
        exports = subprocess.check_output(["llvm-readobj", "--coff-exports", lib], text=True)
        names = set(re.findall(r"\bName: (\w+)", exports))
    elif sys.platform == "darwin":
        # Apple nm prefixes C symbols with one underscore. Ignore
        # undefined framework references but keep every public export.
        exports = subprocess.check_output(["nm", "-gUj", lib], text=True)
        names = {line.removeprefix("_") for line in exports.splitlines() if line}
    else:
        exports = subprocess.check_output(["nm", "-D", "--defined-only", lib], text=True)
        names = {line.split()[-1] for line in exports.splitlines()}
    if not declarations or declarations != names:
        raise SystemExit(f"Header/export mismatch: {sorted(declarations ^ names)}")
    print(f"ABI {major}, {len(names)} exports")
    return major


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", type=Path, help="release directory containing the native build")
    parser.add_argument("archive", type=Path, help="output zip file (must not exist)")
    args = parser.parse_args()
    if sys.platform not in ("win32", "linux", "darwin"):
        parser.error("expected Windows, Linux or macOS")
    windows = os.name == "nt"
    lib = args.profile.resolve() / ("cyberhand_computer_use.dll" if windows
                                    else "libcyberhand_computer_use.dylib" if sys.platform == "darwin"
                                    else "libcyberhand_computer_use.so")
    major = verify(lib)
    dll = ctypes.CDLL(str(lib))
    dll.ch_abi_version.restype = ctypes.c_uint32
    if dll.ch_abi_version() != major:
        raise SystemExit("Header ABI version does not match the loaded library")
    files = {
        lib.name: lib,
        "include/cyberhand.h": source / "include/cyberhand.h",
        "examples/capture.c": source / "examples/capture.c",
        "examples/capture.py": source / "examples/capture.py",
        "README.md": source / "README.md",
        "LICENSE": repo / "LICENSE",
        "native-notices.txt": repo / "docs/native-notices.txt",
    }
    if windows:
        files[lib.name + ".lib"] = Path(str(lib) + ".lib")
    # Verify that the complete allowlist exists before creating any output.
    # Build paths may also contain debug symbols or a CLI with its own config.
    for path in files.values():
        if not path.is_file() or not path.stat().st_size:
            raise SystemExit(f"Missing or empty bundle member: {path}")
    with ZipFile(args.archive, mode="x", compression=ZIP_DEFLATED) as archive:
        for name, path in files.items():
            archive.write(path, name)
    with ZipFile(args.archive) as archive:
        if set(archive.namelist()) != set(files) or archive.testzip():
            raise SystemExit("Bundle integrity check failed")
    print(args.archive, args.archive.stat().st_size, "bytes")


if __name__ == "__main__":
    main()
