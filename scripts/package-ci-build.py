"""Package an explicitly selected experimental CI binary and notices."""
import hashlib
from pathlib import Path
import re
import subprocess
import sys
import zipfile


def main():
    platform, version, revision = sys.argv[1:]
    if not re.fullmatch(r"[a-f0-9]{40}", revision) or not re.fullmatch(
        r"\d+\.\d+\.\d+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?", version
    ):
        raise SystemExit("Invalid build metadata.")
    out = Path("target/ci-artifact")
    out.mkdir()
    prefix = f"Velocal-Ride-{version}-{revision[:12]}-{platform}-test"
    bundle = out / f"{prefix}.zip"
    notes = ["LICENSE", "THIRD_PARTY_NOTICES.md", "PRIVACY.md", "CHANGELOG.md"]
    record = out / "BUILD.txt"
    record.write_text(
        f"Velocal Ride {version} · experimental CI build\nGit revision {revision}\n"
        f"Platform {platform}\nNo installer, hardware validation, signing or notarization is implied.\n",
        encoding="utf-8",
    )
    if platform == "macos-intel":
        app = Path("target/release/bundle/macos/Velocal Ride.app")
        for note in notes:
            if (app / "Contents" / "Resources" / note).read_bytes() != Path(note).read_bytes():
                raise SystemExit("App resource mismatch.")
        subprocess.run(["ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", app, bundle], check=True)
    elif platform in {"linux-x64", "windows-x64"}:
        suffix = ".exe" if platform == "windows-x64" else ""
        with zipfile.ZipFile(bundle, "x", zipfile.ZIP_DEFLATED) as archive:
            # The app and the command line tool that writes the device report.
            for name in (f"velocal-trainer-app{suffix}", f"velocal-trainer{suffix}"):
                archive.write(Path("target/release", name), name)
            if platform == "windows-x64":
                # cmd.exe needs CRLF, whatever the checkout has.
                lines = Path("scripts/device-report.cmd").read_bytes().splitlines()
                archive.writestr("device-report.cmd", b"".join(line + b"\r\n" for line in lines))
            for note in notes:
                archive.write(note)
    else:
        raise SystemExit("Unexpected platform.")
    with (out / "SHA256SUMS").open("x", encoding="utf-8", newline="\n") as checksums:
        for path in (bundle, record):
            value = hashlib.sha256(path.read_bytes()).hexdigest()
            checksums.write(f"{value}  {path.name}\n")


if __name__ == "__main__":
    main()
