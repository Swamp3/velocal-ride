# Private reporting

This desktop preview has no public support channel yet. Before launch, the
maintainer must enable GitHub private vulnerability reporting and verify the
private reporting link from a non-maintainer account.

For an issue involving unintended resistance, personal information or credentials,
contact the maintainer privately. Once enabled, use the repository's Security
tab and **Report a vulnerability**. Do not post private information in issues.

Include the app version, platform, trainer model and firmware, ride mode, and
whether resistance returned to an easy setting. Describe what happened without
repeating a hazardous situation. Use synthetic data when possible. Omit location
traces, heart rate, account names, device identifiers, API keys, calendar URLs,
databases and unredacted logs. Revoke exposed credentials at the provider.

## Dependency inventory

Run `make sbom` to generate `target/velocal.cdx.json` offline. This CycloneDX
1.6 inventory describes both lockfiles, including build tools, workspace
packages, tests and platform-specific dependencies. It is broader than an
individual compiled binary. It excludes the OS, compiler and system libraries.

The checks compare package identities with the locks and validate references
in the dependency graph. CI retains the file with the tested revision. The
private package includes its own checksummed copy. These checks cover
inventory consistency only. They do not compare packages against security
advisories or establish that a version is free of vulnerabilities.

## Weekly inventory review

The **Weekly CycloneDX inventory** workflow runs Mondays at 06:17 UTC on the
GitHub default branch. Actions also offers a manual run. Once the workflow
exists on GitHub, open its run summary to see the revision and the additions
and removals since the first-parent commit from seven days ago. A version
change appears in both lists. A new repository without comparable lockfiles
starts with a baseline. No release is created.

The workflow retains the CycloneDX JSON and summary for 35 days, subject to
repository limits. Reproduce the report from a full Git checkout with
`make weekly-inventory`. This checks the dependency list against the lockfiles.
A clean report provides no information about newly disclosed vulnerabilities
in unchanged versions.
