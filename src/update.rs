//! In-app update: download the release asset for this platform and replace the
//! running executable with it.
//!
//! A release ships several files (one per platform, plus a Windows installer and
//! zips); asking the user to open the release page, pick the right one and run
//! an installer again for every update is more work than checking for the
//! update. This module resolves the release asset that belongs to this build,
//! downloads it with progress, stages it next to the running executable and
//! swaps it in on restart:
//!
//! * Windows: the running `.exe` is renamed to `seex.exe.old`, the new one is
//!   put in its place and started; the old file is removed at the next start.
//! * Linux / macOS: the `.tar.gz` is unpacked and its `seex` binary replaces the
//!   running file (renaming over a running executable is allowed on Unix).
//!
//! The network and the swap both report errors instead of panicking, so the UI
//! can fall back to the release page when the folder is not writable (an
//! installation under Program Files, say) or the download fails.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const DOWNLOAD_BASE: &str = "https://github.com/mufei01/seex/releases/download";

/// GitHub's release endpoints for this repository. The same URLs are used
/// through the mirror: GitHub's API and release assets are served through
/// gh-proxy, so both the update check and the download can avoid contacting
/// GitHub directly.
pub const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/mufei01/seex/releases/latest";
pub const GITHUB_RELEASES_WEB_URL: &str = "https://github.com/mufei01/seex/releases/latest";
pub const MIRROR_BASE: &str = "https://gh-proxy.com/";

/// Where update checks and downloads go: straight to GitHub (the original URL)
/// or through the GitHub proxy selected by the user.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum UpdateSource {
    #[default]
    GitHub,
    Mirror,
}

impl UpdateSource {
    /// Reads the value stored in the config. Anything other than "mirror"
    /// falls back to the original GitHub URL so a stale or hand-edited config
    /// never breaks update checks.
    pub fn from_config(value: &str) -> Self {
        if value.trim().eq_ignore_ascii_case("mirror") {
            Self::Mirror
        } else {
            Self::GitHub
        }
    }

    pub fn as_config(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::Mirror => "mirror",
        }
    }

    /// Sends `url` through the selected source. A URL that is already on the
    /// mirror is left alone so repeated calls cannot double-prefix it.
    pub fn rewrite_url(self, url: &str) -> String {
        match self {
            Self::GitHub => url.to_string(),
            Self::Mirror => {
                if url.starts_with(MIRROR_BASE) {
                    url.to_string()
                } else {
                    format!("{MIRROR_BASE}{url}")
                }
            }
        }
    }

    pub fn api_url(self) -> String {
        self.rewrite_url(GITHUB_RELEASES_API_URL)
    }

    pub fn web_url(self) -> String {
        self.rewrite_url(GITHUB_RELEASES_WEB_URL)
    }
}

/// The asset a release of `tag` ships for `os` / `arch`, named the way the
/// release workflow names it (`seex-<tag>-<os>-<arch>.exe` on Windows,
/// `.tar.gz` elsewhere). `None` for a platform that has no build.
pub fn asset_name(tag: &str, os: &str, arch: &str) -> Option<String> {
    let (platform, extension) = match (os, arch) {
        ("windows", "x86_64") => ("windows-x86_64", "exe"),
        ("windows", "aarch64") => ("windows-aarch64", "exe"),
        ("linux", "x86_64") => ("linux-x86_64", "tar.gz"),
        ("linux", "aarch64") => ("linux-aarch64", "tar.gz"),
        ("macos", "aarch64") => ("macos-aarch64", "tar.gz"),
        _ => return None,
    };
    Some(format!("seex-{tag}-{platform}.{extension}"))
}

/// The asset name for the platform this build runs on.
pub fn current_asset_name(tag: &str) -> Option<String> {
    asset_name(tag, std::env::consts::OS, std::env::consts::ARCH)
}

/// Where GitHub serves the release asset.
pub fn asset_url(tag: &str, asset: &str) -> String {
    format!("{DOWNLOAD_BASE}/{tag}/{asset}")
}

/// The download URL for this build's asset, rewritten for the update source
/// the user picked. The release asset list already carries the full GitHub
/// URL; when that list is missing (the web fallback), the URL the release
/// workflow's naming implies is used instead.
pub fn release_asset_url_for_source(
    source: UpdateSource,
    tag: &str,
    os: &str,
    arch: &str,
    assets: &[(String, String)],
) -> Option<String> {
    let asset = asset_name(tag, os, arch)?;
    let original = assets
        .iter()
        .find(|(name, _)| name == &asset)
        .map(|(_, url)| url.clone())
        .unwrap_or_else(|| asset_url(tag, &asset));
    Some(source.rewrite_url(&original))
}

/// Downloads `url` into a folder under the system temp directory, reporting
/// `(bytes written, total size when the server sent one)` as it goes. Returns
/// the downloaded file's path; a partial download is discarded.
pub fn download_asset(
    url: &str,
    asset_name: &str,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("seex-update");
    fs::create_dir_all(&dir)
        .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    let part = dir.join(format!("{asset_name}.part"));
    let target = dir.join(asset_name);
    let _ = fs::remove_file(&part);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .user_agent(format!("seex/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|error| error.to_string())?;
        let mut response = client
            .get(url)
            .send()
            .await
            .map_err(|error| format!("download failed: {error}"))?;
        if !response.status().is_success() {
            return Err(format!("download failed: HTTP {}", response.status()));
        }
        let total = response.content_length();
        let mut file = fs::File::create(&part)
            .map_err(|error| format!("could not write {}: {error}", part.display()))?;
        let mut written = 0u64;
        progress(0, total);
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| format!("download failed: {error}"))?
        {
            file.write_all(&chunk)
                .map_err(|error| format!("could not write {}: {error}", part.display()))?;
            written += chunk.len() as u64;
            progress(written, total);
        }
        file.flush().ok();
        drop(file);
        if let Some(total) = total
            && written != total
        {
            let _ = fs::remove_file(&part);
            return Err(format!(
                "download incomplete: got {written} of {total} bytes"
            ));
        }
        let _ = fs::remove_file(&target);
        fs::rename(&part, &target)
            .map_err(|error| format!("could not store the download: {error}"))?;
        Ok(target)
    })
}

/// Replaces the running executable with `downloaded` and starts it. On success
/// the new process is launched and this one exits — the function only returns
/// when something went wrong, with a message the UI shows beside the link to
/// the release page.
pub fn install_downloaded(downloaded: &Path, tag: &str) -> Result<(), String> {
    let current = std::env::current_exe()
        .map_err(|error| format!("cannot locate the running executable: {error}"))?;
    #[cfg(windows)]
    {
        let _ = tag;
        stage_windows(&current, downloaded)?;
        launch_and_exit(&current)
    }
    #[cfg(unix)]
    {
        let binary = unpack_archive(downloaded, tag)?;
        stage_unix(&current, &binary)?;
        launch_and_exit(&current)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (&current, downloaded, tag);
        Err("automatic update is not supported on this platform; use the release page".to_string())
    }
}

/// Puts `downloaded` in place of `current` on Windows: a running `.exe` cannot
/// be overwritten, but it can be renamed aside, and the old file is removed at
/// the next start-up. On failure the original is put back.
#[cfg(any(windows, test))]
fn stage_windows(current: &Path, downloaded: &Path) -> Result<(), String> {
    let parent = current
        .parent()
        .ok_or_else(|| "the running executable has no folder".to_string())?;
    let staged = parent.join("seex.exe.new");
    let old = parent.join("seex.exe.old");
    let _ = fs::remove_file(&old);
    fs::copy(downloaded, &staged).map_err(|error| {
        format!(
            "cannot write {}: {error} (put seex in a folder you can write to, or update from the release page)",
            staged.display()
        )
    })?;
    fs::rename(current, &old).map_err(|error| {
        let _ = fs::remove_file(&staged);
        format!(
            "cannot move {} aside: {error} (put seex in a folder you can write to, or update from the release page)",
            current.display()
        )
    })?;
    if let Err(error) = fs::rename(&staged, current) {
        let _ = fs::rename(&old, current);
        return Err(format!("cannot replace {}: {error}", current.display()));
    }
    Ok(())
}

/// Unpacks the Unix release archive into the download folder and returns its
/// `seex` binary.
#[cfg(any(unix, test))]
#[cfg_attr(not(unix), allow(dead_code))]
fn unpack_archive(downloaded: &Path, tag: &str) -> Result<PathBuf, String> {
    let base = downloaded.parent().unwrap_or_else(|| Path::new("."));
    let extract = base.join(format!("extract-{tag}"));
    let _ = fs::remove_dir_all(&extract);
    fs::create_dir_all(&extract)
        .map_err(|error| format!("cannot prepare {}: {error}", extract.display()))?;
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(downloaded)
        .arg("-C")
        .arg(&extract)
        .status()
        .map_err(|error| format!("cannot run tar: {error}"))?;
    if !status.success() {
        return Err("cannot unpack the update archive".to_string());
    }
    find_unpacked_binary(&extract)
        .ok_or_else(|| "the update archive has no seex binary".to_string())
}

/// Replaces `current` with `binary` on Unix: copy next to it, mark executable,
/// then rename over it (allowed while the old file is running).
#[cfg(any(unix, test))]
fn stage_unix(current: &Path, binary: &Path) -> Result<(), String> {
    let parent = current
        .parent()
        .ok_or_else(|| "the running executable has no folder".to_string())?;
    let staged = parent.join(".seex.new");
    fs::copy(binary, &staged).map_err(|error| {
        format!(
            "cannot write {}: {error} (put seex in a folder you can write to, or update from the release page)",
            staged.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("cannot make {} executable: {error}", staged.display()))?;
    }
    fs::rename(&staged, current).map_err(|error| {
        let _ = fs::remove_file(&staged);
        format!(
            "cannot replace {}: {error} (put seex in a folder you can write to, or update from the release page)",
            current.display()
        )
    })
}

/// The `seex` binary inside the unpacked release archive
/// (`seex-<tag>-<platform>/seex`).
#[cfg_attr(not(unix), allow(dead_code))]
fn find_unpacked_binary(root: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let candidate = path.join("seex");
            if candidate.is_file() {
                return Some(candidate);
            }
            if let Some(found) = find_unpacked_binary(&path) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|name| name == "seex") {
            return Some(path);
        }
    }
    None
}

/// Starts the new executable and ends this process with success.
fn launch_and_exit(exe: &Path) -> Result<(), String> {
    let _ = Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start the new version: {error}"))?;
    std::process::exit(0)
}

/// Removes the files a previous update left behind (`seex.exe.old` on Windows,
/// a `.seex.new` from a failed Unix swap). Called once at start-up.
pub fn cleanup_old_binary() {
    let Ok(current) = std::env::current_exe() else {
        return;
    };
    let Some(parent) = current.parent() else {
        return;
    };
    let _ = fs::remove_file(parent.join("seex.exe.old"));
    let _ = fs::remove_file(parent.join(".seex.new"));
    let _ = fs::remove_file(parent.join("seex.exe.new"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_every_platform_asset_the_way_the_release_workflow_does() {
        assert_eq!(
            asset_name("v6.0.0", "windows", "x86_64").as_deref(),
            Some("seex-v6.0.0-windows-x86_64.exe")
        );
        assert_eq!(
            asset_name("v6.0.0", "windows", "aarch64").as_deref(),
            Some("seex-v6.0.0-windows-aarch64.exe")
        );
        assert_eq!(
            asset_name("v6.0.0", "linux", "x86_64").as_deref(),
            Some("seex-v6.0.0-linux-x86_64.tar.gz")
        );
        assert_eq!(
            asset_name("v6.0.0", "linux", "aarch64").as_deref(),
            Some("seex-v6.0.0-linux-aarch64.tar.gz")
        );
        assert_eq!(
            asset_name("v6.0.0", "macos", "aarch64").as_deref(),
            Some("seex-v6.0.0-macos-aarch64.tar.gz")
        );
        assert_eq!(asset_name("v6.0.0", "linux", "riscv64"), None);
        assert_eq!(asset_name("v6.0.0", "macos", "x86_64"), None);
    }

    #[test]
    fn takes_the_url_from_the_release_asset_list_and_falls_back_to_the_naming() {
        let mine = asset_name("v6.0.0", "linux", "x86_64").unwrap();
        let assets = vec![
            (
                "seex-v6.0.0-windows-x86_64.exe".to_string(),
                "https://example.test/win.exe".to_string(),
            ),
            (
                mine.clone(),
                "https://example.test/linux.tar.gz".to_string(),
            ),
        ];
        assert_eq!(
            release_asset_url_for_source(
                UpdateSource::GitHub,
                "v6.0.0",
                "linux",
                "x86_64",
                &assets
            )
            .as_deref(),
            Some("https://example.test/linux.tar.gz")
        );
        // No asset list (web fallback): the URL the workflow naming implies.
        assert_eq!(
            release_asset_url_for_source(UpdateSource::GitHub, "v6.0.0", "windows", "x86_64", &[])
                .as_deref(),
            Some(
                "https://github.com/mufei01/seex/releases/download/v6.0.0/seex-v6.0.0-windows-x86_64.exe"
            )
        );
        assert_eq!(
            release_asset_url_for_source(UpdateSource::GitHub, "v6.0.0", "linux", "riscv64", &[]),
            None
        );
    }

    #[test]
    fn mirror_source_rewrites_the_check_and_download_urls() {
        assert_eq!(UpdateSource::from_config("github"), UpdateSource::GitHub);
        assert_eq!(UpdateSource::from_config("mirror"), UpdateSource::Mirror);
        assert_eq!(UpdateSource::from_config(" MIRROR "), UpdateSource::Mirror);
        assert_eq!(UpdateSource::from_config(""), UpdateSource::GitHub);
        assert_eq!(UpdateSource::Mirror.as_config(), "mirror");
        assert_eq!(UpdateSource::GitHub.as_config(), "github");

        assert_eq!(
            UpdateSource::Mirror.api_url(),
            "https://gh-proxy.com/https://api.github.com/repos/mufei01/seex/releases/latest"
        );
        assert_eq!(
            UpdateSource::GitHub.api_url(),
            "https://api.github.com/repos/mufei01/seex/releases/latest"
        );
        assert_eq!(
            UpdateSource::Mirror.web_url(),
            "https://gh-proxy.com/https://github.com/mufei01/seex/releases/latest"
        );

        let mine = asset_name("v7.3.1", "windows", "x86_64").unwrap();
        let mirror =
            release_asset_url_for_source(UpdateSource::Mirror, "v7.3.1", "windows", "x86_64", &[])
                .unwrap();
        assert_eq!(
            mirror,
            format!(
                "https://gh-proxy.com/https://github.com/mufei01/seex/releases/download/v7.3.1/{mine}"
            )
        );
        // A URL already routed through the mirror is not prefixed twice.
        assert_eq!(UpdateSource::Mirror.rewrite_url(&mirror), mirror);

        // The release asset list wins over the naming convention and is
        // routed through the selected source too.
        let listed = vec![(
            mine,
            "https://github.com/mufei01/seex/releases/download/x/asset.exe".to_string(),
        )];
        assert_eq!(
            release_asset_url_for_source(
                UpdateSource::Mirror,
                "v7.3.1",
                "windows",
                "x86_64",
                &listed,
            )
            .as_deref(),
            Some(
                "https://gh-proxy.com/https://github.com/mufei01/seex/releases/download/x/asset.exe"
            )
        );
        assert_eq!(
            release_asset_url_for_source(
                UpdateSource::GitHub,
                "v7.3.1",
                "windows",
                "x86_64",
                &listed,
            )
            .as_deref(),
            Some("https://github.com/mufei01/seex/releases/download/x/asset.exe")
        );
    }

    #[test]
    fn stages_the_new_binary_and_keeps_the_old_one_aside() {
        let dir = std::env::temp_dir().join(format!("seex-stage-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let current = dir.join("seex.exe");
        fs::write(&current, b"old").unwrap();
        let downloaded = dir.join("downloaded.exe");
        fs::write(&downloaded, b"new").unwrap();

        stage_windows(&current, &downloaded).unwrap();
        assert_eq!(fs::read(&current).unwrap(), b"new");
        assert_eq!(fs::read(dir.join("seex.exe.old")).unwrap(), b"old");
        assert!(!dir.join("seex.exe.new").exists());

        // Unix staging: the binary replaces the file in place.
        let binary = dir.join("unpacked");
        fs::write(&binary, b"newer").unwrap();
        stage_unix(&current, &binary).unwrap();
        assert_eq!(fs::read(&current).unwrap(), b"newer");
        assert!(!dir.join(".seex.new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn finds_the_binary_inside_the_unpacked_archive() {
        let dir = std::env::temp_dir().join(format!("seex-update-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let inner = dir.join("seex-v6.0.0-linux-x86_64");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("seex"), "binary").unwrap();
        assert_eq!(find_unpacked_binary(&dir), Some(inner.join("seex")));
        let _ = fs::remove_dir_all(&dir);
    }
}
