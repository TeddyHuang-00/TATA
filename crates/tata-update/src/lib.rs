//! Checks GitHub releases for a newer TATA and installs it.
//!
//! Installed copies carry the receipt that cargo-dist's installer writes;
//! for them an update reruns the newest installer, which replaces only the
//! binaries (in `~/.cargo/bin`). The workspace (`~/TATA` by default) is never
//! touched. Copies built from source or installed some other way are only
//! told that a newer release exists, with a link to download it.

use axoupdater::{AxoUpdater, ReleaseSource, ReleaseSourceType, Version};
use serde::Serialize;

const OWNER: &str = "TeddyHuang-00";
const REPO: &str = "TATA";
/// Where to download a release by hand.
pub const RELEASES_URL: &str = "https://github.com/TeddyHuang-00/TATA/releases/latest";
/// Set (to anything) to skip the check at startup.
pub const DISABLE_ENV: &str = "TATA_NO_UPDATE_CHECK";

/// The two installable packages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum App {
    /// `tata-gui`.
    Desktop,
    /// `tata` (CLI and MCP server).
    Cli,
}

impl App {
    /// The cargo-dist package name (also the installer receipt's name).
    const fn package(self) -> &'static str {
        match self {
            Self::Desktop => "tata-app",
            Self::Cli => "tata-cli",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("could not check for updates: {0}")]
    Check(String),
    #[error("the update could not be installed: {0}")]
    Install(String),
    #[error(
        "this copy was not installed by the TATA installer; download the new version from {RELEASES_URL}"
    )]
    NotManaged,
}

/// The outcome of a check.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Check {
    UpToDate {
        current: String,
    },
    Available {
        current: String,
        latest: String,
        /// `true` when [`install`] can update this copy in place; otherwise
        /// the user downloads it from [`RELEASES_URL`].
        installable: bool,
    },
}

/// Whether updates are checked at startup.
pub fn enabled() -> bool {
    std::env::var_os(DISABLE_ENV).is_none()
}

/// An updater for this executable, from its install receipt if it has one.
fn managed(app: App) -> Option<AxoUpdater> {
    let mut updater = AxoUpdater::new_for(app.package());
    updater.load_receipt().ok()?;
    updater
        .check_receipt_is_for_this_executable()
        .unwrap_or(false)
        .then_some(updater)
}

/// Looks for a release newer than `current` (the running version).
pub async fn check(app: App, current: &str) -> Result<Check, UpdateError> {
    let err = |e: axoupdater::errors::AxoupdateError| UpdateError::Check(e.to_string());
    let installable = managed(app).is_some();
    let mut updater = managed(app).unwrap_or_else(|| {
        let mut u = AxoUpdater::new_for(app.package());
        u.set_release_source(ReleaseSource {
            release_type: ReleaseSourceType::GitHub,
            owner: OWNER.to_owned(),
            name: REPO.to_owned(),
            app_name: app.package().to_owned(),
        });
        u
    });
    let current_version: Version = current
        .parse()
        .map_err(|e: <Version as std::str::FromStr>::Err| UpdateError::Check(e.to_string()))?;
    if !installable {
        updater
            .set_current_version(current_version.clone())
            .map_err(err)?;
    }
    let latest = updater.query_new_version().await.map_err(err)?.cloned();
    Ok(match latest {
        Some(latest) if latest > current_version => Check::Available {
            current: current.to_owned(),
            latest: latest.to_string(),
            installable,
        },
        _ => Check::UpToDate {
            current: current.to_owned(),
        },
    })
}

/// Installs the newest release over this copy and returns its version. The
/// running program keeps working; the new version starts next time.
pub async fn install(app: App) -> Result<String, UpdateError> {
    let mut updater = managed(app).ok_or(UpdateError::NotManaged)?;
    updater.disable_installer_output();
    let result = updater
        .run()
        .await
        .map_err(|e| UpdateError::Install(e.to_string()))?;
    result
        .map(|r| r.new_version.to_string())
        .ok_or_else(|| UpdateError::Install("already up to date".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_match_the_installers() {
        assert_eq!(App::Desktop.package(), "tata-app");
        assert_eq!(App::Cli.package(), "tata-cli");
    }

    #[test]
    fn a_source_build_is_not_installable() {
        // Test binaries have no install receipt.
        assert!(managed(App::Cli).is_none());
    }
}
