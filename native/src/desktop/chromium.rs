//! Bun-free Chromium downloader and extractor matching Playwright's `browsers.json` layout.
//! Replaces spawning `bun playwright-core/cli.js install chromium` with direct download + `tar`.
#![allow(dead_code)]
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const DEFAULT_REVISION: &str = "1248";
pub const DEFAULT_VERSION: &str = "156.0.8078.4";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromiumSpec {
    pub revision: String,
    pub version: String,
    pub platform: &'static str,
    pub url: String,
    pub executable_rel: &'static str,
}

#[derive(Deserialize)]
struct BrowsersManifest {
    browsers: Vec<BrowserEntry>,
}

#[derive(Deserialize)]
struct BrowserEntry {
    name: String,
    revision: String,
    #[serde(rename = "browserVersion")]
    browser_version: String,
}

fn valid_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn valid_version(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && !s.starts_with('.')
        && !s.ends_with('.')
}

fn platform_info(os: &str, arch: &str) -> Result<(&'static str, &'static str), String> {
    match (os, arch) {
        ("windows", _) | ("win32", _) => Ok(("win64", "chrome-win64/chrome.exe")),
        ("linux", _) => Ok(("linux64", "chrome-linux64/chrome")),
        ("macos", "aarch64") | ("darwin", "arm64") => Ok((
            "mac-arm64",
            "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        )),
        ("macos", _) | ("darwin", _) => Ok((
            "mac-x64",
            "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        )),
        _ => Err(format!("Unsupported Chromium platform: {os}/{arch}")),
    }
}

pub fn resolve_spec(
    browsers_json: Option<&str>,
    os: &str,
    arch: &str,
) -> Result<ChromiumSpec, String> {
    let (revision, version) = if let Some(raw) = browsers_json {
        let manifest: BrowsersManifest =
            serde_json::from_str(raw).map_err(|e| format!("Invalid browsers.json: {e}"))?;
        let entry = manifest
            .browsers
            .into_iter()
            .find(|b| b.name == "chromium")
            .ok_or_else(|| "browsers.json missing chromium entry".to_owned())?;
        (entry.revision, entry.browser_version)
    } else {
        (DEFAULT_REVISION.to_owned(), DEFAULT_VERSION.to_owned())
    };
    if !valid_digits(&revision) {
        return Err("Invalid Chromium revision".to_owned());
    }
    if !valid_version(&version) {
        return Err("Invalid Chromium version".to_owned());
    }
    let (platform, executable_rel) = platform_info(os, arch)?;
    let url = format!(
        "https://storage.googleapis.com/chrome-for-testing-public/{version}/{platform}/chrome-{platform}.zip"
    );
    Ok(ChromiumSpec {
        revision,
        version,
        platform,
        url,
        executable_rel,
    })
}

pub async fn install_chromium(
    client: &reqwest::Client,
    install_dir: &Path,
    spec: &ChromiumSpec,
    force: bool,
) -> Result<PathBuf, String> {
    let target_dir = install_dir.join(format!("chromium-{}", spec.revision));
    let executable = target_dir.join(spec.executable_rel);
    if !force && executable.exists() {
        return Ok(executable);
    }
    std::fs::create_dir_all(&target_dir)
        .map_err(|e| format!("Failed to create Chromium directory: {e}"))?;
    let temp = tempfile::Builder::new()
        .prefix("polygate-chromium-")
        .suffix(".zip")
        .tempfile_in(install_dir)
        .map_err(|e| format!("Failed to create temp zip: {e}"))?;
    let response = client
        .get(&spec.url)
        .send()
        .await
        .map_err(|e| format!("Chromium download failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Chromium download answered HTTP {}",
            response.status()
        ));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("Chromium download interrupted: {e}"))?;
    std::fs::write(temp.path(), &bytes)
        .map_err(|e| format!("Failed to write Chromium archive: {e}"))?;
    let status = tokio::process::Command::new("tar")
        .arg("-xf")
        .arg(temp.path())
        .arg("-C")
        .arg(&target_dir)
        .status()
        .await
        .map_err(|e| format!("Failed to run tar extractor: {e}"))?;
    if !status.success() {
        return Err(format!("tar exited with status {status}"));
    }
    if !executable.exists() {
        return Err("Chromium archive extracted without expected executable".to_owned());
    }
    Ok(executable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_default_and_manifest_specs_and_rejects_bad_revisions() {
        let win = resolve_spec(None, "windows", "x86_64").unwrap();
        assert_eq!(win.revision, DEFAULT_REVISION);
        assert_eq!(win.platform, "win64");
        assert!(win.url.ends_with("/win64/chrome-win64.zip"));
        assert_eq!(win.executable_rel, "chrome-win64/chrome.exe");

        let manifest =
            r#"{"browsers":[{"name":"chromium","revision":"1300","browserVersion":"157.0.1.2"}]}"#;
        let mac = resolve_spec(Some(manifest), "darwin", "arm64").unwrap();
        assert_eq!(mac.revision, "1300");
        assert_eq!(mac.platform, "mac-arm64");
        assert!(mac.url.contains("/157.0.1.2/mac-arm64/"));

        let bad_rev = r#"{"browsers":[{"name":"chromium","revision":"../evil","browserVersion":"157.0.1.2"}]}"#;
        assert!(resolve_spec(Some(bad_rev), "linux", "x86_64").is_err());

        let bad_ver =
            r#"{"browsers":[{"name":"chromium","revision":"1300","browserVersion":"1.2/../x"}]}"#;
        assert!(resolve_spec(Some(bad_ver), "linux", "x86_64").is_err());
    }
}
