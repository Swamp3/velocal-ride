# Contributing to Velocal Ride

This is a desktop source preview. Contributions intended for inclusion are
under the same [Apache 2.0 with Commons Clause terms](LICENSE) as the project.
Submit only work you have permission to contribute. See [licensing](docs/LICENSING.md).
Please do not send third-party code, proprietary protocols under NDA, private
rides or training calendars. `make capture` stores raw trainer packets under
the Git-ignored `trainer-recordings/` directory. Do not force-add that directory
or share recordings in issues or pull requests. Use synthetic protocol fixtures.
Run `make check-recordings` after staging changes; CI runs the same check. To
run it automatically before each local commit, opt in with
`git config --local core.hooksPath .githooks` **only if you are not already
using custom hooks**. Otherwise, add `make check-recordings` to your existing
pre-commit hook without replacing it.

## Where work goes

Use `dev` for the next version. Start normal work there and send it back there.

```sh
git switch dev
git switch -c feature/route-preview
```

Use `bugfix/<topic>` for routine fixes. Reserve `hotfix/<topic>` for urgent
production repairs based on `main`. Send a hotfix to `main` by pull request and
merge the production fix back into `dev`. Never push directly to production.
See [release policy](docs/RELEASE.md) for promotions and protection settings.

## Build and test

The reference build uses Apple Silicon macOS, Xcode Command Line Tools, Rust
1.93 with rustfmt and Clippy, Node 24, pnpm 12.28, Python 3.11+ and Make.
Use the committed lockfiles. The first dependency install needs network access.

```sh
make check
make app-fake
```

Try the demo circuit in an empty library. For manual fallback checks, use
`TRAINER=fake-sim make app-fake` for grade-only control or
`TRAINER=fake-drop make app-fake` for a dropped link. The
[development guide](docs/DEVELOPMENT.md#quit-and-release) lists the others. Keep tests offline and
use generated fixtures. Never contact overpass-api.de. The ignored live tests
are manual checks only and must stay out of CI.

**Hardware matters.** Commands such as `make sim`, `make erg` and `make release`
change real resistance. Use `make bundle` to build the app. Preserve the limits
in `crates/trainer/src/control.rs`, the easy target before giving up control,
and the ability to stop a ride. Include fake trainer regression tests for changes
to resistance, transitions, disconnects and shutdown. Mark untested hardware clearly.

## Pull requests

- Open a draft while you work. The full checks on macOS, Windows and Linux start once it is ready for review.
- Explain the rider's problem, the change and how you tested it.
- Add a regression test for a bug and update the Unreleased changelog for user-visible changes.
- For screen changes check keyboard use and the 800 × 600 and 1100 × 820 layouts.
- Keep changes focused. Document new dependencies, license terms, external services and data flows.
- Redact names, precise locations, health data, private links and device identifiers.
- Follow [private reporting guidance](SECURITY.md) for sensitive issues.
