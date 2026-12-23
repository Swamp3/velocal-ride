# Desktop release checklist

Preparation is local. This document does not authorize creating a public
repository, pushing branches or tags, rewriting history or publishing binaries.
`make release` is a hardware recovery command that changes trainer resistance.
Use `make bundle` for development. Run `make candidate` on macOS to remap the
builder's home path, check the executable and prepare a private test archive
with a matching source archive, SBOM and checksums under `target/candidate`. Never distribute a development build.

## 0.1.0-alpha.1 · private rehearsal

Prepare the Apple Silicon macOS app and the matching source snapshot locally.
Real KICKR resistance verification remains pending and can be completed later.
Record the exact revision used for both archives. This version identifies a
test candidate only. No tag, release date or public download is implied.

| Item | Check before handing to a tester |
| --- | --- |
| macOS app archive | Extract to a clean directory, launch the packaged executable with `--demo` and finish a simulated ride. Label the architecture and signing status. |
| Source archive | Extract separately, follow the [build instructions](../CONTRIBUTING.md#build-and-test), run `make check` and try `make app-fake` without any untracked files from the original checkout. |
| Dependency inventory | Verify the CycloneDX file accompanies both archives. Run `make sbom` and review any difference in package versions or sources. A vulnerability review remains separate. |
| Checksums | Run `shasum -a 256` on both final files. Verify the saved checksums with `shasum -a 256 -c` from the directory containing the files. |
| Release notes | Include the version, revision, installation steps, known limitations, pending hardware checks and recovery instructions. |
| License materials | Include the Apache 2.0 text, Commons Clause condition and third-party notices with both distributions. Describe Velocal Ride as source-available. |

## Branch policy

| Branch | Start from | Pull request target |
| --- | --- | --- |
| `dev` | Next version, default branch | `main` for a production release |
| `feature/<topic>` | `dev` | `dev` |
| `bugfix/<topic>` | `dev` | `dev` |
| `hotfix/<topic>` | Current production `main` | `main`, then merge `main` back into `dev` |
| `main` | Live production | Keep at the shipped production revision |

Use a hotfix only for urgent production repairs. Before the first production
release, use `bugfix/`. Preserve merge ancestry when bringing a production fix
back to development. Never move an existing release tag.

## Before opening the repository

- [ ] Keep a private backup including pending work. Review the exact public file
  list, history, author addresses, commit messages and binary metadata. Prefer a
  reviewed initial snapshot in a separate repository if the original history
  should stay private. Preserve credits and required notices.
- [ ] Check the selected license materials, dependency notices, artwork, workouts, captured
  Bluetooth packets, calendar samples and map fixtures. Remove private data,
  replace questionable samples and check the remaining tests still pass.
- [ ] Check for secrets in source, history, logs and build artifacts. Exclude ride
  databases, location traces, real calendar URLs and signing material. Rotate any
  exposed credentials. Document storage, deletion and outgoing requests.
- [ ] Review service terms for public use. Verify the standard package disables
  private-build [Nominatim](https://operations.osmfoundation.org/policies/nominatim/)
  lookup and accepts coordinates locally.
- [ ] Verify a clean build from tracked files and lockfiles. Review support and
  private reporting instructions before accepting external reports.

### Rehearse a history-free source snapshot

On a clean, reviewed revision, run the following locally. The output is a
private candidate for inspection. No branches or repository settings change.

```sh
mkdir -p target
git archive --format=tar --prefix=velocal-ride/ HEAD > target/source-review.tar
tar -tf target/source-review.tar
python3 scripts/dependency-inventory.py
```

The archive excludes local agent configuration and unused design studies.
Inspect all remaining files, including test fixtures and development notes.
Extract into an empty directory and rerun `make check`. If starting fresh, use
only approved files in the new repository and retain the original privately.
Do not push the original refs or treat export-ignore as a privacy boundary.
For the first public repository, start development on `dev` and initialize
production from a reviewed release baseline. The existing private `main`
is historical and is not a shipped build.

## GitHub setup after authorization

Set `dev` as the default. Open a pull request that is ready for review, so `checks.yml`
runs once, and select its macOS job **Desktop checks** as a required check. In
Settings → Branches, create an active [protection rule for main](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/about-protected-branches).
Require a pull request, resolved conversations and successful required checks.
Apply the rule to administrators, disable bypass, and leave force pushes and
deletions disabled. Require an independent approval once a second maintainer
can review. Verify the rule is active and a failing PR cannot merge.
Local branches alone provide no GitHub protection.

Run untrusted contributions without signing or publishing credentials. Restrict
signing to a reviewed revision and a maintainer-approved release job.

### Hosted builds

**Desktop builds** runs only when started by hand on `dev` or `main`. Full checks on
macOS, Windows and Linux run in **Checks** for pull requests that are ready for review.
Find four downloadable artifacts at the bottom of the run's **Summary** page
(must be signed into GitHub). Names contain the platform and full source commit.
Each artifact contains an explicit set of deliverables and a SHA-256 manifest.
Artifacts are retained for seven days.

- `macos-arm64`: Apple Silicon `.app` ZIP, matching Git source archive,
  CycloneDX SBOM, build record and checksums. The ZIP is not Developer ID signed
  or notarized and this is not yet a supported public installer.
- `macos-intel`, `windows-x64`, `linux-x64`: experimental CI builds, not the
  supported first-alpha downloads. The Windows and Linux ZIPs hold bare
  executables and notices, not installers. A successful build does not verify
  installation, Bluetooth or trainer behavior.

[Standard GitHub-hosted runners are free for public repositories](https://docs.github.com/en/actions/concepts/billing-and-usage).
No credits application is needed for this workflow. Do not opt into larger
runners or extra artifact storage without the maintainer's approval.
This repository is source-available under Apache 2.0 with Commons Clause,
not licensed under an OSI-approved open-source license.

### Assemble a GitHub prerelease draft from CI

1. Merge the reviewed source into `dev`. Make all application versions agree
   (Tauri config, frontend package, Cargo package and lockfile). Check the
   planned tag locally: `python3 scripts/check-release.py --tag v0.1.0-alpha.1`.
   The workflow rejects any tag other than `v` plus the exact application version.
2. On GitHub, choose **Actions → Desktop builds → Run workflow**, select that
   branch, and enter the exact prerelease tag in **draft_tag**. Leaving it
   empty builds and uploads artifacts only. This run and the checks of the
   merged pull request should be green before publication.
3. The run builds all four architectures, then extracts and checks the Apple
   Silicon source and compares its regenerated CycloneDX inventory. This stage
   also retains a dependency license review CSV; it is not a substitute for
   bundled license notices. The draft job downloads only the Apple Silicon
   artifact from the same run, checks its file list, commit and SHA-256 sums, and
   stages it in a GitHub **draft prerelease** pinned to the run's exact commit.
   It verifies GitHub's stored asset digests. Nothing is tagged or published by
   this workflow. Existing nonmatching assets cause a failure rather than
   silently overwriting files; review or remove stale draft files manually.
4. Review the draft, its candidate revision and all five assets. Run the
   hardware and clean-install checks below. Before a public macOS download,
   sign and notarize the approved build, rebuild and verify the checksums,
   and finalize a dated changelog entry. Run
   `python3 scripts/check-release.py --release --tag <version-tag>`.
   Confirm the tag points to the exact commit used for the final files.
5. The maintainer publishes from the draft **only after** the above gates pass.
   Mark the alpha as a prerelease; do not promote experimental platform
   artifacts to public installers. Never move an existing release tag.

To verify a trusted candidate archive locally, pass its exact source and SBOM
paths. This check executes the archive's build scripts:

```sh
bash scripts/check-source.sh <source.tar.gz> <inventory.cdx.json>
```

## Support links

The README and GitHub funding file point to Buy Me a Coffee. Add GitHub
Sponsors only after the maintainer confirms an active profile. Verify both
links on the default branch before announcing support options.

## Candidate checks

- [ ] Record the Git revision, OS, CPU architecture and build tools. Run
  `make check`. Keep live network tests out of CI.
- [ ] Build with `make bundle`. Run `make app-fake` using a fresh test profile.
  Import a GPX, start, pause, resume, finish, inspect History and export FIT.
  Repeat with `TRAINER=fake-sim make app-fake` and check manual targets.
- [ ] Verify an upgrade with disposable copies of ride data. Check old rides,
  settings and FIT export. Document how to restore a backup if migration fails.
- [ ] Complete the local diagnostics checks below using synthetic data.
- [ ] Complete the real-bike checks below. Treat failed resistance release,
  unexplained resistance drift or lost recordings as blockers.
- [ ] For public macOS distribution, sign and notarize the final package, test
  opening the downloaded artifact on a clean account and verify its checksum.
  Record architecture explicitly. Exclude untested desktop installers.

### Local diagnostics

1. Use `TRAINER=fake-drop make app-fake`. Start a simulated ride and inspect
   the sequence around the link loss, reconnect attempt and final release.
   Verify that successful and failed operations are distinguishable.
2. Check local log retention and the documented inspection and removal steps.
   No diagnostic upload should occur. Inspect any copy before sharing it
   privately. Keep raw Bluetooth captures separate from routine diagnostics.
3. Use synthetic markers in route, file, location and device names. Check
   diagnostics for accidental disclosure of these markers, identifiers, private
   URLs, keys, paths, coordinates, health data or raw device packets.
4. Test storage failures with a fake sink or disposable profile. An unavailable
   log must never prevent stopping, releasing resistance or saving a ride.

## Bike checks

The rider runs these from their own Bluetooth-enabled terminal or the candidate
app. Close competing cycling apps first. Keep the checks separate and start at
a comfortable effort. If resistance is unexpected, stop the test. Verify easy
pedals after each controlled ride. Use the existing release action if needed.

Record build revision, macOS version, exact KICKR model, firmware, gearing
configuration, profile values, elapsed time and pass/fail for each row.
Keep raw logs private. All rows await candidate-specific results.

| Check | Action | Evidence to record |
| --- | --- | --- |
| Connection | Scan, select the bike, check compatibility without a strap | Reported capabilities, no resistance change, disconnect |
| Flat road | Repeat the [synthetic level circuit](flat-test.gpx) in grade mode without ERG or a workout. Hold a comfortable steady cadence in 2/7, pause and repeat after resuming. Try 2/9 separately if comfortable. Keep profile and gearing settings fixed. | Early and settled watts, cadence, gear, grade and speed in each interval. Note when effort drops and whether it repeats |
| Terrain | Ride a gentle climb, crest and descent | Displayed grade, response to changes and return to flat load |
| ERG | Start a comfortable workout, pause, resume, then end it on the road | Target tracking, easy pause and smooth return to grade control |
| Controls | Check six assignments, holds, brakes and shifts | One action per press, no unintended assignments |
| Reconnect | At low effort interrupt and restore Bluetooth | Loss indication, same bike reconnects, controlled return |
| Release | On separate rides test Stop, window close and Quit in grade and ERG modes | Easy pedals after each exit and a saved ride |
| Endurance | Complete a sustained ride, inspect History, export FIT | Duration, link losses, any drift and successful export |

For comparison with another app, use separate sessions with matching bike
settings, cadence, terrain and riding mode. Record measured power. Keep trainer
speed separate from virtual road speed. Repeat a discrepancy before changing
defaults for all riders. Other FTMS trainers remain unverified.

## Version and release record

1. Keep user-visible changes under **Unreleased** in `CHANGELOG.md`. For every
   release, including a prerelease or hotfix, create a dated version heading,
   retain the relevant categories and open a fresh Unreleased section.
2. Match the app version in `app/package.json`, `app/src-tauri/Cargo.toml`, `Cargo.lock` and
   `app/src-tauri/tauri.conf.json`. Use a unique tag such as `v0.1.0-alpha.1`
   for a tested prerelease on `dev`. Production tags refer to `main`.
3. Run `python3 scripts/check-release.py --release` before publishing. Resolve
   missing release records and license materials. A local candidate may still
   have an undated changelog while it awaits verification.
4. After authorization, prepare a [draft GitHub Release](https://docs.github.com/en/repositories/releasing-projects-on-github/managing-releases-in-a-repository)
   from the exact tested commit. Include that version's changelog, supported OS
   and hardware, installation instructions, known issues, assets and SHA-256
   checksums. Mark experimental builds as prereleases.
5. Verify the draft and checksums before a separate manual publication decision.
   If a release fails, retain the previous known-good download, document the
   problem and ship a new patch version after retesting.
