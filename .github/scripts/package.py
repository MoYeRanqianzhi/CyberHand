"""Package a native release build and smoke-test the extracted CLI."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def package(tag):
    # Derive the platform from the compiler that built the native binary.
    # An unexpected runner architecture must never get an x86-64 filename.
    compiler = subprocess.check_output(["rustc", "-vV"], text=True)
    host = next(line.split()[1] for line in compiler.splitlines() if line.startswith("host:"))
    binary, archive_format = {
        "x86_64-pc-windows-msvc": ("cyberhand.exe", "zip"),
        "x86_64-unknown-linux-gnu": ("cyberhand", "gztar"),
    }[host]
    name = f"cyberhand-{tag}-{host}"
    output = Path("target/dist").resolve()
    output.mkdir(parents=True, exist_ok=True)

    # Stage an explicit file list in a fresh directory. In particular, never
    # include Cargo intermediates or arbitrary files from a local checkout.
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp) / name
        root.mkdir()
        shutil.copy2(Path("target/release") / binary, root / binary)
        for path in ("README.md", "LICENSE", "docs/cursors.png",
                     "crates/cyberhand-use/README.md", "crates/cyberhand-use/LICENSE"):
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, root / path)
        archive = shutil.make_archive(str(output / name), archive_format, temp, name)

        # Running the extracted file also catches a lost Unix executable bit
        # or a missing runtime dependency on the build platform.
        extracted = Path(temp) / "extracted"
        shutil.unpack_archive(archive, extracted)
        cli = extracted / name / binary
        # Loader warnings can accompany a successful exit and pollute every
        # invocation. Surface them alongside the version in a failed check.
        version = subprocess.check_output(
            [cli, "--version"], text=True, stderr=subprocess.STDOUT
        ).strip()
        if version != f"cyberhand {tag.removeprefix('v')}":
            raise SystemExit(f"Unexpected binary version for {tag}: {version}")
        subprocess.run([cli, "use", "--help"], check=True, stdout=subprocess.DEVNULL)
        print(archive)


if __name__ == "__main__":
    package(sys.argv[1])
