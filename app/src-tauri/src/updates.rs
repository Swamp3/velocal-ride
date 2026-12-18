//! An advisory check for public releases. This never downloads or executes an update.

use crate::Ctl;
use semver::Version;
use serde::Deserialize;
use std::time::Duration;
use tauri::AppHandle;

const RELEASES: &str = "https://github.com/Swamp3/velocal-ride/releases";
const LATEST_STABLE: &str = "https://api.github.com/repos/Swamp3/velocal-ride/releases/latest";
const RECENT_RELEASES: &str =
    "https://api.github.com/repos/Swamp3/velocal-ride/releases?per_page=30";
const RESPONSE_LIMIT: u64 = 2 * 1024 * 1024;
const WAIT_UNTIL_IDLE: &str = "Finish your ride before checking for updates.";
const UNAVAILABLE: &str = "Couldn’t check for updates. Try again when you’re online.";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

fn select_update(installed: &Version, releases: Vec<Release>) -> Option<Version> {
    releases
        .into_iter()
        .filter_map(|release| {
            if release.draft || (installed.pre.is_empty() && release.prerelease) {
                return None;
            }

            let tag = release.tag_name.strip_prefix('v')?;
            let version = Version::parse(tag).ok()?;
            // Preview/stable flags must agree with the tag. Ignore ambiguous entries.
            if release.prerelease == version.pre.is_empty() {
                return None;
            }
            version.cmp_precedence(installed).is_gt().then_some(version)
        })
        .max_by(Version::cmp_precedence)
}

fn check(installed: &Version) -> anyhow::Result<Option<Version>> {
    let stable = installed.pre.is_empty();
    let config = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(8)))
        .build();
    let agent: ureq::Agent = config.into();
    let response = agent
        .get(if stable {
            LATEST_STABLE
        } else {
            RECENT_RELEASES
        })
        .header("User-Agent", "Velocal-Ride")
        .header("Accept", "application/vnd.github+json")
        .call();
    // GitHub returns 404 when the repository has no published stable release.
    if stable && matches!(response, Err(ureq::Error::StatusCode(404))) {
        return Ok(None);
    }
    let mut response = response?;
    anyhow::ensure!(
        response.status().is_success(),
        "non-success release response"
    );
    let bytes = response
        .body_mut()
        .with_config()
        .limit(RESPONSE_LIMIT)
        .read_to_vec()?;
    let releases = if stable {
        vec![serde_json::from_slice(&bytes)?]
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok(select_update(installed, releases))
}

#[derive(serde::Serialize)]
pub struct InstalledApp {
    version: String,
    revision: Option<&'static str>,
}

fn short_revision(revision: &str) -> Option<&str> {
    (matches!(revision.len(), 40 | 64) && revision.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| &revision[..12])
}

#[tauri::command]
pub fn installed_app(app: AppHandle) -> InstalledApp {
    InstalledApp {
        version: app.package_info().version.to_string(),
        revision: option_env!("VELOCAL_REVISION").and_then(short_revision),
    }
}

#[tauri::command]
pub async fn check_app_update(
    app: AppHandle,
    controller: Ctl<'_>,
) -> Result<Option<String>, String> {
    if controller.busy() {
        return Err(WAIT_UNTIL_IDLE.into());
    }
    let installed = app.package_info().version.clone();
    tauri::async_runtime::spawn_blocking(move || check(&installed))
        .await
        .map_err(|_| UNAVAILABLE.to_owned())?
        .map(|latest| latest.map(|version| version.to_string()))
        .map_err(|_| UNAVAILABLE.into())
}

#[tauri::command(async)]
pub fn open_app_releases(controller: Ctl) -> Result<(), String> {
    if controller.busy() {
        return Err(WAIT_UNTIL_IDLE.into());
    }
    // Always open this one URL in the system browser. The webview and release
    // response cannot supply URLs, paths, or shell arguments.
    #[cfg(target_os = "macos")]
    let command: (&str, Option<&str>) = ("open", None);
    #[cfg(target_os = "linux")]
    let command: (&str, Option<&str>) = ("xdg-open", None);
    #[cfg(windows)]
    let command = ("rundll32.exe", Some("url.dll,FileProtocolHandler"));
    std::process::Command::new(command.0)
        .args(command.1)
        .arg(RELEASES)
        .status()
        .ok()
        .filter(|status| status.success())
        .map(|_| ())
        .ok_or_else(|| "Couldn’t open the releases page in your browser.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag_name: &str, prerelease: bool, draft: bool) -> Release {
        Release {
            tag_name: tag_name.into(),
            prerelease,
            draft,
        }
    }

    fn winner(installed: &str, releases: Vec<Release>) -> Option<String> {
        select_update(&Version::parse(installed).unwrap(), releases).map(|v| v.to_string())
    }

    #[test]
    fn stable_installs_do_not_show_prereleases_or_drafts() {
        assert_eq!(
            winner(
                "1.0.0",
                vec![
                    release("v1.1.0", false, false),
                    release("v2.0.0-beta.1", true, false),
                    release("v3.0.0", false, true),
                    release("v4.0.0-rc.1", false, false),
                    release("v5.0.0", true, false),
                ],
            ),
            Some("1.1.0".into())
        );
    }

    #[test]
    fn prerelease_numbers_sort_numerically_and_stable_supersedes_preview() {
        assert_eq!(
            winner(
                "0.1.0-alpha.2",
                vec![
                    release("v0.1.0-alpha.10", true, false),
                    release("v0.1.0-alpha.9", true, false),
                    release("v0.1.0-alpha.11", true, true),
                ],
            ),
            Some("0.1.0-alpha.10".into())
        );
        assert_eq!(
            winner("0.1.0-rc.1", vec![release("v0.1.0", false, false)],),
            Some("0.1.0".into())
        );
    }

    #[test]
    fn only_a_git_revision_is_displayed() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(short_revision(hash), Some("0123456789ab"));
        assert_eq!(short_revision("local-build@untrusted"), None);
    }

    #[test]
    fn empty_older_unrecognized_and_build_only_tags_are_not_updates() {
        assert_eq!(winner("1.1.0", vec![]), None);
        assert_eq!(
            winner(
                "1.1.0+build.1",
                vec![
                    release("v1.0.0", false, false),
                    release("v1.1.0+build.2", false, false),
                    release("latest", false, false),
                    release("2.0.0", false, false),
                ],
            ),
            None
        );
    }
}
