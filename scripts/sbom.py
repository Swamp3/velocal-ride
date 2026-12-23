"""Generate a CycloneDX 1.6 inventory from Cargo and pnpm locks, offline."""
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import tomllib
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[1]
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def rust_graph(packages):
    components, edges, targets = [], [], []
    ids = {}
    for package in packages:
        name, version = package["name"], package["version"]
        key = f"{name} {version}"
        require(key not in ids, f"Ambiguous Cargo package: {key}")
        component = {"type": "library", "name": name, "version": version}
        if "source" in package:
            require(package["source"] == REGISTRY, f"Review new Cargo source for {key}")
            digest = package.get("checksum", "")
            require(re.fullmatch("[0-9a-f]{64}", digest), f"Invalid checksum for {key}")
            ref = f"pkg:cargo/{name}@{quote(version, safe='')}"
            component.update(purl=ref, hashes=[{"alg": "SHA-256", "content": digest}])
        else:
            ref = f"workspace:{name}@{version}"
            if name in ("velocal-trainer-app", "velocal-trainer"):
                component["type"] = "application"
                targets.append(ref)
        component["bom-ref"] = ref
        components.append(component)
        ids[key] = ref
        ids[name] = ref if name not in ids else None
    require(len(targets) == 2, "Expected desktop and CLI entry points")
    for package, component in zip(packages, components):
        deps = []
        for dep in package.get("dependencies", []):
            require(ids.get(dep), f"Unknown or ambiguous Cargo dependency: {dep}")
            deps.append(ids[dep])
        edges.append({"ref": component["bom-ref"], "dependsOn": deps})
    return components, edges, targets


def verify_graph(bom):
    refs = [bom["metadata"]["component"]["bom-ref"]]
    refs.extend(component["bom-ref"] for component in bom["components"])
    require(len(refs) == len(set(refs)), "Duplicate component reference")
    graph = {edge["ref"]: edge.get("dependsOn", []) for edge in bom["dependencies"]}
    require(len(graph) == len(bom["dependencies"]), "Duplicate dependency edge")
    require(set(graph) == set(refs), "Dependency graph and component inventory disagree")
    for deps in graph.values():
        require(all(dep in graph for dep in deps), "Unresolved dependency reference")
    pending, visited = [refs[0]], set()
    while pending:
        ref = pending.pop()
        if ref not in visited:
            visited.add(ref)
            pending.extend(graph[ref])
    require(len(visited) == len(graph), "Unreachable component in dependency graph")


def npm_packages(lock):
    # pnpm lockfile v9 uses one two-space key per package. Fail closed on layout changes.
    require(lock.startswith("lockfileVersion: '9.0'"), "Review pnpm lockfile format")
    section = lock.split("\npackages:\n", 1)[1].split("\nsnapshots:\n", 1)[0]
    return {key.strip("'") for key in re.findall(r"^  (\S+):$", section, re.M)}


def generate():
    version = json.loads((ROOT / "app/package.json").read_text())["version"]
    with tempfile.TemporaryDirectory() as folder:
        output = Path(folder) / "ui.json"
        # Windows starts pnpm.cmd only by its full name.
        subprocess.run([shutil.which("pnpm") or "pnpm", "sbom", "--lockfile-only", "--sbom-format", "cyclonedx",
                        "--sbom-spec-version", "1.6", "--sbom-type", "application",
                        "--out", str(output)], cwd=ROOT / "app", check=True, stdout=subprocess.DEVNULL)
        bom = json.loads(output.read_text())
    require(bom["specVersion"] == "1.6" and bom["bomFormat"] == "CycloneDX", "Unexpected SBOM format")
    expected = npm_packages((ROOT / "app/pnpm-lock.yaml").read_text())
    actual = {f"{p.get('group') + '/' if p.get('group') else ''}{p['name']}@{p['version']}"
              for p in bom["components"]}
    require(expected and actual == expected, "Frontend SBOM differs from pnpm lockfile")
    ui = bom["metadata"]["component"]
    require(ui["version"] == version, "Frontend version mismatch")
    cargo = tomllib.loads((ROOT / "Cargo.lock").read_text())
    components, edges, targets = rust_graph(cargo["package"])
    require(f"workspace:velocal-trainer-app@{version}" in targets, "Desktop version mismatch")
    root = {"type": "application", "name": "Velocal Ride", "version": version, "bom-ref": "velocal"}
    bom["metadata"]["component"] = root
    bom["components"].extend([ui, *components])
    bom["dependencies"].extend(edges)
    bom["dependencies"].append({"ref": root["bom-ref"], "dependsOn": [ui["bom-ref"], *targets]})
    verify_graph(bom)
    path = ROOT / "target/velocal.cdx.json"
    path.parent.mkdir(exist_ok=True)
    path.write_text(json.dumps(bom, indent=2) + "\n")
    print(f"{path.name}: {len(expected)} npm and {len(components)} Rust packages, including workspace crates")


if __name__ == "__main__":
    generate()
