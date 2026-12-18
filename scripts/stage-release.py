"""Verify this run's Apple Silicon artifact, then stage it in an unpublished draft."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import urllib.error
import urllib.parse
import urllib.request


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


OPENER = urllib.request.build_opener(NoRedirect())


def api(method, url, data=None, content_type="application/json"):
    request = urllib.request.Request(
        url, data=data, method=method, headers={
            "Authorization": "Bearer " + os.environ["GH_TOKEN"],
            "Accept": "application/vnd.github+json",
            "Content-Type": content_type,
            "X-GitHub-Api-Version": "2022-11-28",
        },
    )
    with OPENER.open(request, timeout=90) as response:
        return json.load(response)


def json_bytes(value):
    return json.dumps(value).encode()


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            value.update(chunk)
    return value.hexdigest()


def verify_artifact(directory, tag, revision):
    if not re.fullmatch(r"v\d+\.\d+\.\d+-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*", tag):
        raise SystemExit("Draft staging requires a v-prefixed prerelease tag.")
    if not re.fullmatch(r"[a-f0-9]{40}", revision):
        raise SystemExit("Expected a complete source commit SHA.")
    prefix = f"Velocal-Ride-{tag[1:]}-{revision[:12]}"
    checked = {
        f"{prefix}-macos-arm64-test.zip", f"{prefix}-source.tar.gz",
        f"{prefix}.cdx.json", "BUILD.txt",
    }
    entries = {path.name: path for path in directory.iterdir()}
    if entries.keys() != checked | {"SHA256SUMS"} or any(
        path.is_symlink() or not path.is_file() for path in entries.values()
    ):
        raise SystemExit("Unexpected release artifact contents.")
    hashes = {}
    for line in entries["SHA256SUMS"].read_text().splitlines():
        match = re.fullmatch(r"([a-f0-9]{64})  ([A-Za-z0-9.-]+)", line)
        if not match or match[2] not in checked or match[2] in hashes:
            raise SystemExit("Unexpected checksum manifest entry.")
        hashes[match[2]] = match[1]
    if hashes.keys() != checked or any(digest(entries[name]) != value for name, value in hashes.items()):
        raise SystemExit("Missing or incorrect artifact checksum.")
    record = entries["BUILD.txt"].read_text().splitlines()
    if record[:3] != [
        f"Velocal Ride {tag[1:]} · private test build", f"Git revision {revision}", "Architecture arm64",
    ]:
        raise SystemExit("Build record version, architecture or revision mismatch.")
    return entries


def stage(entries, tag, revision):
    if os.environ["GITHUB_REPOSITORY"] != "Swamp3/velocal-ride":
        raise SystemExit("Draft staging is only enabled for the upstream repository.")
    base = "https://api.github.com/repos/Swamp3/velocal-ride"
    escaped = urllib.parse.quote(tag, safe="")
    try:
        api("GET", f"{base}/git/ref/tags/{escaped}")
    except urllib.error.HTTPError as error:
        if error.code != 404:
            raise
    else:
        raise SystemExit("Version tag already exists; refusing to move or overwrite it.")

    releases = []
    for page in range(1, 21):
        batch = api("GET", f"{base}/releases?per_page=100&page={page}")
        releases.extend(release for release in batch if release["tag_name"] == tag)
        if len(batch) < 100:
            break
    else:
        raise SystemExit("Could not verify release uniqueness.")
    if len(releases) > 1 or releases and not releases[0]["draft"]:
        raise SystemExit("Found an ambiguous or published release; refusing to modify it.")

    current = releases[0] if releases else {}
    note = (
        "<!-- velocal-ci:start -->\n"
        f"**CI candidate for review, not for public distribution.**\n\n"
        f"Revision: `{revision}`. Apple Silicon macOS only; no Developer ID signing or notarization. "
        "Verify the attached source and application with `shasum -a 256 -c SHA256SUMS`.\n\n"
        "Complete the hardware, signing, notarization and release checklist before publishing.\n"
        "<!-- velocal-ci:end -->"
    )
    body = re.sub(
        r"<!-- velocal-ci:start -->.*?<!-- velocal-ci:end -->\s*", "",
        current.get("body") or "", count=1, flags=re.DOTALL,
    ).strip()
    # Replace the one provisional candidate line from the initial manual draft;
    # release prose and other maintainer edits are retained.
    body = body.replace("### Candidate files (verified locally, not attached yet)", "### Candidate files")
    body = re.sub(
        r"^Candidate revision: \[`[0-9a-f]{12}`\]\(https://github\.com/Swamp3/velocal-ride/commit/[0-9a-f]{40}\)\.[^\n]*\n*",
        "", body, count=1, flags=re.MULTILINE,
    )
    if not body:
        body = "See [the release checklist](https://github.com/Swamp3/velocal-ride/blob/dev/docs/RELEASE.md) for verification and publication."
    payload = {
        "tag_name": tag, "target_commitish": revision, "draft": True, "prerelease": True,
        "name": current.get("name") or f"Velocal Ride {tag[1:]}", "body": f"{note}\n\n{body}",
    }
    assets = {asset["name"]: asset for asset in current.get("assets", [])}
    if set(assets) - entries.keys():
        raise SystemExit("Existing draft has different assets. Review it manually; nothing was overwritten.")
    for name, asset in assets.items():
        if asset["state"] != "uploaded" or asset.get("digest") != "sha256:" + digest(entries[name]):
            raise SystemExit(f"Existing draft asset differs: {name}. Review it manually; nothing was overwritten.")
    if current:
        release = api("PATCH", f"{base}/releases/{int(current['id'])}", json_bytes(payload))
    else:
        release = api("POST", f"{base}/releases", json_bytes(payload))
    if not release["draft"] or not release["prerelease"] or release["target_commitish"] != revision or release["tag_name"] != tag:
        raise SystemExit("GitHub did not accept the requested draft, version and revision.")
    upload = f"https://uploads.github.com/repos/Swamp3/velocal-ride/releases/{int(release['id'])}/assets"
    for name, path in sorted(entries.items()):
        if name in assets:
            continue
        result = api("POST", f"{upload}?{urllib.parse.urlencode({'name': name})}", path.read_bytes(), "application/octet-stream")
        if result["state"] != "uploaded" or result.get("digest") != "sha256:" + digest(path):
            raise SystemExit(f"GitHub could not verify uploaded bytes: {name}")
    final = api("GET", f"{base}/releases/{int(release['id'])}")
    if (
        not final["draft"] or not final["prerelease"] or final["tag_name"] != tag
        or final["target_commitish"] != revision or {
            asset["name"]: asset.get("digest") for asset in final["assets"]
            if asset["state"] == "uploaded"
        } != {name: "sha256:" + digest(path) for name, path in entries.items()}
    ):
        raise SystemExit("GitHub draft did not match the verified CI output.")
    print(f"Draft only: {final['html_url']}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("tag")
    parser.add_argument("revision")
    parser.add_argument("--stage", action="store_true", help="create or update an unpublished GitHub draft")
    args = parser.parse_args()
    entries = verify_artifact(args.directory, args.tag, args.revision)
    print(f"Verified {len(entries)} release files for {args.tag} at {args.revision}")
    if args.stage:
        stage(entries, args.tag, args.revision)


if __name__ == "__main__":
    try:
        main()
    except urllib.error.HTTPError as error:
        sys.exit(f"GitHub request failed ({error.code}); inspect the draft and retry without replacing assets.")
