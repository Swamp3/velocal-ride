"""Summarize package identity changes without executing historical project code."""
import json
import subprocess
import tomllib
from urllib.parse import unquote

from sbom import ROOT, npm_packages, require


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def locked(cargo, pnpm):
    rust = {f"cargo/{p['name']}@{p['version']}" for p in tomllib.loads(cargo)["package"]
            if "source" in p}
    return rust | {"npm/" + name for name in npm_packages(pnpm)}


def summarize(current, previous):
    if previous is None:
        return ["No comparable lockfiles seven days ago. This run establishes a baseline."]
    lines = []
    for label, entries in [("Added", current - previous), ("Removed", previous - current)]:
        lines.extend([f"### {label} ({len(entries)})", ""])
        lines.extend("    " + item for item in sorted(entries))
        lines.append("")
    return lines


def main():
    bom = json.loads((ROOT / "target/velocal.cdx.json").read_text())
    current = locked((ROOT / "Cargo.lock").read_text(), (ROOT / "app/pnpm-lock.yaml").read_text())
    refs = {unquote(p["purl"].removeprefix("pkg:")) for p in bom["components"]
            if p.get("purl", "").startswith(("pkg:cargo/", "pkg:npm/")) and p["type"] == "library"}
    require(refs == current, "External package identities differ from the lockfiles")
    base = git("rev-list", "--first-parent", "-1", "--before=7 days ago", "HEAD")
    previous = None
    files = ("Cargo.lock", "app/pnpm-lock.yaml")
    if base and len(git("ls-tree", "--name-only", base, "--", *files).splitlines()) == 2:
        previous = locked(*(git("show", f"{base}:{path}") for path in files))
    lines = [
        "## Weekly CycloneDX inventory", "",
        f"Revision `{git('rev-parse', 'HEAD')}` · {len(current)} external packages.",
        "Inventory consistency only. No advisory matching.", "",
    ]
    if previous is not None:
        lines.extend([f"Compared with `{base}`. Version changes appear as removal and addition.", ""])
    lines.extend(summarize(current, previous))
    report = "\n".join(lines).rstrip() + "\n"
    (ROOT / "target/inventory-week.md").write_text(report)
    print(report)


if __name__ == "__main__":
    main()
