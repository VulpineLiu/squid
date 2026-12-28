//! Git-backed update channel, matching the model used by nex_shift.
//!
//! Installers and a `squid-update.json` manifest live on an orphan `releases`
//! branch in the origin repository. GitHub mirrors the source but does not carry
//! that branch. A checkout over HTTPS is the whole update server. The app
//! verifies the installer's exact byte length and SHA256 before it can run, and
//! verifies a detached Ed25519 signature when a release key was baked into the
//! build. A helper replaces the app after it exits.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use squid_core::settings::Settings;
use tauri::{AppHandle, Emitter, Manager};

const BAKED_MANIFEST_URL: &str = match option_env!("SQUID_UPDATE_URL") {
    Some(url) => url,
    None => "",
};
pub(crate) const SIGNATURE_FILE: &str = "squid-update.sig";
const ENV_MANIFEST_URL: &str = "SQUID_UPDATE_URL";
const BAKED_PUBLIC_KEY: &str = match option_env!("SQUID_UPDATE_PUBKEY") {
    Some(key) => key,
    None => "",
};
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
/// The manifest is a small JSON document. Refuse an oversized response instead of
/// letting a broken or hostile feed exhaust memory.
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
/// The rule-pack manifest lists every rule in a pack, so it is allowed to be
/// bigger than the installer manifest without being unlimited.
const MAX_INTEL_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const SUPPORTED_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Artifact {
    file: String,
    sha256: String,
    size: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct ReleaseManifest {
    schema: u32,
    version: String,
    date: String,
    notes: String,
    artifacts: BTreeMap<String, Artifact>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub state: String,
    pub current_version: String,
    pub available_version: String,
    pub file_name: String,
    pub size: u64,
    pub sha256: String,
    pub notes: String,
    pub date: String,
    pub path: Option<String>,
    pub message: String,
    pub feed_url: String,
    pub signed: bool,
    pub artifact_key: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProgress {
    downloaded: u64,
    total: u64,
    state: String,
}

#[derive(Default)]
pub struct UpdateState {
    pub status: std::sync::Mutex<Option<UpdateStatus>>,
    manifest: std::sync::Mutex<Option<ReleaseManifest>>,
    signed: std::sync::Mutex<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdatePrefs {
    pub update_check_enabled: bool,
    last_update_check_day: i64,
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        Self {
            update_check_enabled: true,
            last_update_check_day: 0,
        }
    }
}

fn prefs_path() -> PathBuf {
    Settings::config_dir().join("updates.json")
}

pub fn load_prefs() -> UpdatePrefs {
    fs::read_to_string(prefs_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_prefs(prefs: &UpdatePrefs) -> Result<(), String> {
    let path = prefs_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(prefs).map_err(|error| error.to_string())?;
    fs::write(path, text).map_err(|error| error.to_string())
}

fn unix_day() -> i64 {
    chrono::Utc::now().timestamp() / 86_400
}

fn update_check_due(interval: Duration) -> bool {
    let prefs = load_prefs();
    if !prefs.update_check_enabled {
        return false;
    }
    let elapsed = unix_day().saturating_sub(prefs.last_update_check_day);
    elapsed >= (interval.as_secs() / 86_400).max(1) as i64
}

fn note_update_check() {
    let mut prefs = load_prefs();
    prefs.last_update_check_day = unix_day();
    let _ = save_prefs(&prefs);
}

#[tauri::command]
pub async fn set_update_check_enabled(enabled: bool) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut prefs = load_prefs();
        prefs.update_check_enabled = enabled;
        save_prefs(&prefs)?;
        Ok(enabled)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn current_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

pub fn manifest_url() -> String {
    std::env::var(ENV_MANIFEST_URL)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| (!BAKED_MANIFEST_URL.is_empty()).then(|| BAKED_MANIFEST_URL.to_string()))
        .unwrap_or_default()
}

fn platform_key() -> &'static str {
    std::env::consts::OS
}

fn artifact_keys_for(platform: &str, arch: &str) -> Vec<String> {
    if platform == "windows" && arch == "aarch64" {
        return vec!["windows-arm64".to_string(), "windows".to_string()];
    }
    vec![platform.to_string()]
}

fn select_artifact<'a>(
    manifest: &'a ReleaseManifest,
    platform: &str,
    arch: &str,
) -> Option<(String, &'a Artifact)> {
    artifact_keys_for(platform, arch)
        .into_iter()
        .find_map(|key| manifest.artifacts.get(&key).map(|item| (key, item)))
}

fn artifact_for(manifest: &ReleaseManifest) -> Option<(String, &Artifact)> {
    select_artifact(manifest, platform_key(), std::env::consts::ARCH)
}

pub fn version_is_newer(candidate: &str, current: &str) -> bool {
    let (candidate_number, candidate_pre) = split_version(candidate);
    let (current_number, current_pre) = split_version(current);
    for index in 0..candidate_number.len().max(current_number.len()) {
        let left = candidate_number.get(index).copied().unwrap_or(0);
        let right = current_number.get(index).copied().unwrap_or(0);
        if left != right {
            return left > right;
        }
    }
    match (&candidate_pre, &current_pre) {
        (None, Some(_)) => true,
        (Some(_), None) => false,
        (None, None) => false,
        (Some(left), Some(right)) => prerelease_is_newer(left, right),
    }
}

fn split_version(value: &str) -> (Vec<u64>, Option<Vec<&str>>) {
    let trimmed = value.trim().trim_start_matches('v');
    let core = trimmed.split('+').next().unwrap_or(trimmed);
    let (numbers, pre_release) = match core.split_once('-') {
        Some((head, tail)) => (head, (!tail.is_empty()).then(|| tail.split('.').collect())),
        None => (core, None),
    };
    (
        numbers
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect(),
        pre_release,
    )
}

fn prerelease_is_newer(candidate: &[&str], current: &[&str]) -> bool {
    for index in 0..candidate.len().max(current.len()) {
        match (candidate.get(index), current.get(index)) {
            (None, Some(_)) => return false,
            (Some(_), None) => return true,
            (None, None) => return false,
            (Some(left), Some(right)) => {
                if left == right {
                    continue;
                }
                return match (left.parse::<u64>(), right.parse::<u64>()) {
                    (Ok(left), Ok(right)) => left > right,
                    (Ok(_), Err(_)) => false,
                    (Err(_), Ok(_)) => true,
                    (Err(_), Err(_)) => left > right,
                };
            }
        }
    }
    false
}

fn public_key() -> Result<Option<VerifyingKey>, String> {
    key_from_hex(BAKED_PUBLIC_KEY)
}

pub(crate) fn key_from_hex(value: &str) -> Result<Option<VerifyingKey>, String> {
    let key = value.trim();
    if key.is_empty() {
        return Ok(None);
    }
    let mut bytes = [0u8; 32];
    hex::decode_to_slice(key, &mut bytes)
        .map_err(|_| "The configured release key is not 32 bytes of hex.".to_string())?;
    VerifyingKey::from_bytes(&bytes)
        .map_err(|_| "The configured release key is not an ed25519 public key.".to_string())
        .map(Some)
}

pub(crate) fn signature_url() -> Option<String> {
    let url = manifest_url();
    (!url.is_empty()).then(|| {
        let base = match url.rsplit_once('/') {
            Some((head, _)) => head,
            None => url.as_str(),
        };
        format!("{base}/{SIGNATURE_FILE}")
    })
}

/// The rule-pack channel lives beside the installer manifest but is a different
/// document with a different key. Rotating the release key must not silently
/// rotate who can push rules, and a leaked installer key must not become a
/// rule-injection path, so the two are never read from the same variable.
pub(crate) const INTEL_MANIFEST_FILE: &str = "squid-intel.json";
pub(crate) const INTEL_SIGNATURE_FILE: &str = "squid-intel.sig";
const BAKED_INTEL_PUBLIC_KEY: &str = match option_env!("SQUID_INTEL_PUBKEY") {
    Some(key) => key,
    None => "",
};

/// `…/squid-intel.json` on the same channel as the installers, or `None` when
/// this build has no feed at all.
pub(crate) fn intel_manifest_url() -> Option<String> {
    raw_asset_url(INTEL_MANIFEST_FILE).ok()
}

pub(crate) fn intel_manifest_signature() -> Result<Option<String>, String> {
    let url = match intel_manifest_url() {
        Some(_) => raw_asset_url(INTEL_SIGNATURE_FILE)?,
        None => return Ok(None),
    };
    // An absent signature file is an answer, not a failure: it means the channel
    // publishes unsigned rules, which `verify_against` then reports honestly.
    match fetch_text(&url) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.contains("404") || error.contains("not found") => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn intel_public_key() -> Result<Option<VerifyingKey>, String> {
    key_from_hex(BAKED_INTEL_PUBLIC_KEY)
}

fn verify_manifest(text: &str, signature: Option<&str>) -> Result<bool, String> {
    verify_against(public_key()?.as_ref(), text, signature)
}

pub(crate) fn verify_against(
    key: Option<&VerifyingKey>,
    text: &str,
    signature: Option<&str>,
) -> Result<bool, String> {
    let Some(key) = key else {
        return Ok(false);
    };
    let encoded = signature.ok_or_else(|| {
        "This feed has no squid-update.sig, but this build requires a signed manifest.".to_string()
    })?;
    let decoded = BASE64
        .decode(encoded.trim().as_bytes())
        .map_err(|error| format!("The feed's signature is not valid base64: {error}"))?;
    let signature = Signature::from_slice(&decoded)
        .map_err(|error| format!("The feed's signature is malformed: {error}"))?;
    key.verify_strict(text.as_bytes(), &signature)
        .map_err(|_| "The manifest signature does not match the release key.".to_string())?;
    Ok(true)
}

/// A manifest may only name a file that belongs directly in the release
/// directory. Installer names produced by the release scripts are ASCII, so a
/// strict basename allow-list also keeps path separators, shell metacharacters
/// and Windows device names out of download and handoff paths.
fn safe_artifact_name(value: &str) -> Option<&str> {
    let name = value.trim();
    if name.is_empty()
        || value != name
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name.len() > 200
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return None;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        return None;
    }
    Some(name)
}

fn parse_manifest(text: &str) -> Result<ReleaseManifest, String> {
    let manifest: ReleaseManifest =
        serde_json::from_str(text).map_err(|error| format!("Malformed manifest: {error}"))?;
    if manifest.version.trim().is_empty() {
        return Err("The manifest carries no version.".into());
    }
    if manifest.schema != SUPPORTED_SCHEMA {
        return Err(format!(
            "Manifest schema {} is not supported by this build (expected {SUPPORTED_SCHEMA}).",
            manifest.schema
        ));
    }
    for artifact in manifest.artifacts.values() {
        if safe_artifact_name(&artifact.file).is_none() {
            return Err("The manifest names an unsafe artifact file.".into());
        }
        if artifact.size == 0 {
            return Err(format!("{} has no usable size.", artifact.file));
        }
        if !is_sha256_hex(&artifact.sha256) {
            return Err(format!("{} has no usable SHA256.", artifact.file));
        }
    }
    Ok(manifest)
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|character| character.is_ascii_hexdigit())
}

pub(crate) fn raw_asset_url(file: &str) -> Result<String, String> {
    let base = manifest_url();
    if base.is_empty() {
        return Err("No update feed is configured.".into());
    }
    let file = safe_artifact_name(file)
        .ok_or_else(|| "The manifest names an unsafe artifact file.".to_string())?;
    let directory = base.rsplit_once('/').map(|(head, _)| head).unwrap_or(&base);
    Ok(format!("{directory}/{file}"))
}

pub(crate) fn download(
    url: &str,
    destination: &Path,
    timeout: Duration,
    mut on_tick: impl FnMut(),
) -> Result<(), String> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let _ = fs::remove_file(destination);

    #[cfg(not(target_os = "windows"))]
    let (program, args): (&str, Vec<String>) = (
        "/usr/bin/curl",
        vec![
            "--fail".into(),
            "--silent".into(),
            "--show-error".into(),
            "--location".into(),
            "--max-time".into(),
            timeout.as_secs().to_string(),
            "--output".into(),
            destination.to_string_lossy().to_string(),
            url.to_string(),
        ],
    );
    #[cfg(target_os = "windows")]
    let (program, args): (&str, Vec<String>) = {
        let escaped = destination.to_string_lossy().replace('\'', "''");
        let script = format!(
            "$ProgressPreference='SilentlyContinue'; Invoke-WebRequest -UseBasicParsing -TimeoutSec {} -Uri '{}' -OutFile '{}'",
            timeout.as_secs(),
            url.replace('\'', "''"),
            escaped
        );
        (
            "powershell.exe",
            vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-Command".into(),
                script,
            ],
        )
    };

    let mut command: Command = crate::process::command(program);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start the download: {error}"))?;
    let deadline = Instant::now() + timeout + Duration::from_secs(10);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("The download stalled for {timeout:?}."));
            }
            Ok(None) => {
                on_tick();
                thread::sleep(Duration::from_millis(250));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.to_string());
            }
        }
    };
    if !status.success() {
        let mut detail = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            let _ = stderr.read_to_string(&mut detail);
        }
        let detail = detail.trim().to_string();
        return Err(if detail.is_empty() {
            format!(
                "The download failed (exit {}).",
                status.code().unwrap_or(-1)
            )
        } else {
            detail
        });
    }
    if destination.is_file() {
        Ok(())
    } else {
        Err("The download produced no file.".into())
    }
}

pub(crate) fn fetch_text(url: &str) -> Result<String, String> {
    fetch_document(url, MAX_MANIFEST_BYTES)
}

/// The rule-pack manifest carries one entry per rule, so it gets its own limit
/// rather than the installer manifest's.
pub(crate) fn fetch_intel_text(url: &str) -> Result<String, String> {
    fetch_document(url, MAX_INTEL_MANIFEST_BYTES)
}

/// Fetch one small document and refuse anything over `max_bytes`.
fn fetch_document(url: &str, max_bytes: u64) -> Result<String, String> {
    let target = std::env::temp_dir().join(format!(
        "squid-manifest-{}-{}.json",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    download(url, &target, FETCH_TIMEOUT, || {})?;
    let result = (|| {
        let size = fs::metadata(&target)
            .map_err(|error| error.to_string())?
            .len();
        if size > max_bytes {
            return Err(format!(
                "The update manifest is too large ({size} bytes; limit {max_bytes})."
            ));
        }
        fs::read_to_string(&target).map_err(|error| error.to_string())
    })();
    let _ = fs::remove_file(&target);
    result
}

fn download_directory() -> PathBuf {
    std::env::temp_dir().join("Squid Updates")
}

/// Where the last notice is remembered, outside the app bundle, so an upgrade
/// keeps it and the next launch can still show it.
fn notice_path(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_data_dir().ok()?.join("update-notice.json"))
}

/// What a remembered notice is still worth after this build started, if anything.
///
/// Two things can have changed while Squid was closed. The release may have been
/// installed, in which case the version being advertised is the one now running and
/// the notice has to go. And a `ready` notice promises an installer sitting in a
/// temporary folder the system is free to empty, so that claim is only kept while
/// the file is really there; without it the notice becomes `available`, which is
/// true and simply means downloading again.
fn revive_notice(status: UpdateStatus, running: &str) -> Option<UpdateStatus> {
    if !version_is_newer(&status.available_version, running) {
        return None;
    }
    let mut status = status;
    // The remembered field is the version that asked, not the one answering now.
    status.current_version = running.to_string();
    if status.state == "ready" {
        let installer_on_disk = status
            .path
            .as_deref()
            .is_some_and(|path| Path::new(path).is_file());
        if !installer_on_disk {
            status.state = "available".into();
            status.path = None;
        }
    }
    Some(status)
}

/// Keep the remembered notice in step with the last check. Only a notice worth
/// showing is written; any other outcome clears the file, so a stale answer can
/// never outlive the check that produced it.
fn remember_notice(app: &AppHandle, status: &UpdateStatus) {
    let Some(path) = notice_path(app) else {
        return;
    };
    if !matches!(status.state.as_str(), "available" | "ready") {
        let _ = fs::remove_file(path);
        return;
    }
    if let Ok(text) = serde_json::to_string(status) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(path, text);
    }
}

/// Restore the remembered notice at startup, so a release found yesterday is
/// still announced today. The probe runs at most once a day, so without this the
/// banner appears on the morning a release is found and is gone for every launch
/// after that, including the launch that follows an update.
pub fn restore_notice(app: &AppHandle) {
    if !load_prefs().update_check_enabled {
        return;
    }
    let Some(path) = notice_path(app) else {
        return;
    };
    let remembered: Option<UpdateStatus> = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    let Some(remembered) = remembered else {
        return;
    };
    match revive_notice(remembered, &current_version()) {
        Some(status) => {
            if let Ok(mut guard) = app.state::<UpdateState>().status.lock() {
                *guard = Some(status.clone());
            }
            let _ = app.emit("update://status", status);
        }
        // Read and rejected is still a reason to stop carrying it.
        None => {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn sha256_of(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; 128 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(hex::encode(digest.finalize()))
}

/// Re-check the exact properties that made a download installable. This runs
/// again at install time because the file lives in a writable temp directory
/// between download and handoff.
fn verify_downloaded_artifact(path: &Path, size: u64, sha256: &str) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if !metadata.file_type().is_file() {
        return Err("The downloaded update is not a regular file.".into());
    }
    if metadata.len() != size {
        return Err(format!(
            "The downloaded update changed size: expected {size} bytes, found {}.",
            metadata.len()
        ));
    }
    let actual = sha256_of(path)?;
    if !actual.eq_ignore_ascii_case(sha256) {
        return Err(format!(
            "The downloaded update changed after verification: expected {sha256}, found {actual}."
        ));
    }
    Ok(())
}

fn emit_progress(app: &AppHandle, downloaded: u64, total: u64, state: &str) {
    let _ = app.emit(
        "update://progress",
        UpdateProgress {
            downloaded,
            total,
            state: state.to_string(),
        },
    );
}

/// Report the outcome to every open window, keep it for the next panel mount, and
/// remember the ones worth carrying to the next launch.
fn publish(app: &AppHandle, status: UpdateStatus) -> UpdateStatus {
    if let Ok(mut guard) = app.state::<UpdateState>().status.lock() {
        *guard = Some(status.clone());
    }
    remember_notice(app, &status);
    let _ = app.emit("update://status", status.clone());
    status
}

fn error_status(message: impl Into<String>) -> UpdateStatus {
    UpdateStatus {
        state: "error".into(),
        current_version: current_version(),
        available_version: String::new(),
        file_name: String::new(),
        size: 0,
        sha256: String::new(),
        notes: String::new(),
        date: String::new(),
        path: None,
        message: message.into(),
        feed_url: manifest_url(),
        signed: false,
        artifact_key: String::new(),
    }
}

fn status_for(manifest: &ReleaseManifest, path: Option<PathBuf>, signed: bool) -> UpdateStatus {
    let artifact = artifact_for(manifest);
    let (file_name, size, sha256, artifact_key) = match artifact.as_ref() {
        Some((key, item)) => (
            item.file.clone(),
            item.size,
            item.sha256.clone(),
            key.clone(),
        ),
        None => (String::new(), 0, String::new(), String::new()),
    };
    let newer = version_is_newer(&manifest.version, &current_version());
    let message = if newer && artifact.is_none() {
        format!(
            "Release {} has no artifact for this platform ({}).",
            manifest.version,
            artifact_keys_for(platform_key(), std::env::consts::ARCH).join(" or ")
        )
    } else {
        String::new()
    };
    UpdateStatus {
        state: match (newer, artifact) {
            (true, Some(_)) => "available",
            (true, None) => "unavailable",
            (false, _) => "current",
        }
        .to_string(),
        current_version: current_version(),
        available_version: manifest.version.clone(),
        file_name,
        size,
        sha256,
        notes: manifest.notes.clone(),
        date: manifest.date.clone(),
        path: path.map(|value| value.to_string_lossy().to_string()),
        message,
        feed_url: manifest_url(),
        signed,
        artifact_key,
    }
}

fn remembered_signed(app: &AppHandle) -> bool {
    app.state::<UpdateState>()
        .signed
        .lock()
        .map(|guard| *guard)
        .unwrap_or(false)
}

fn remembered_manifest(app: &AppHandle) -> Option<ReleaseManifest> {
    app.state::<UpdateState>()
        .manifest
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckOutcome {
    pub status: UpdateStatus,
    pub download_ready: bool,
}

#[tauri::command]
pub async fn update_check(app: AppHandle) -> UpdateCheckOutcome {
    let outcome = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || {
            let url = manifest_url();
            if url.is_empty() {
                return Err("This build has no update feed configured.".to_string());
            }
            let text = fetch_text(&url)?;
            let signature = signature_url().and_then(|candidate| fetch_text(&candidate).ok());
            let signed = verify_manifest(&text, signature.as_deref())?;
            let manifest = parse_manifest(&text)?;
            if let Ok(mut guard) = app.state::<UpdateState>().manifest.lock() {
                *guard = Some(manifest.clone());
            }
            if let Ok(mut guard) = app.state::<UpdateState>().signed.lock() {
                *guard = signed;
            }
            Ok::<ReleaseManifest, String>(manifest)
        }
    })
    .await;

    match outcome.unwrap_or_else(|error| Err(error.to_string())) {
        Ok(manifest) => {
            let status = status_for(&manifest, None, remembered_signed(&app));
            let download_ready = status.state == "available";
            UpdateCheckOutcome {
                download_ready,
                status: publish(&app, status),
            }
        }
        Err(error) => UpdateCheckOutcome {
            download_ready: false,
            status: publish(&app, error_status(error)),
        },
    }
}

#[tauri::command]
pub fn update_status(state: tauri::State<'_, UpdateState>) -> Option<UpdateStatus> {
    state.status.lock().ok().and_then(|guard| guard.clone())
}

#[tauri::command]
pub async fn update_download(app: AppHandle) -> Result<UpdateStatus, String> {
    let manifest =
        remembered_manifest(&app).ok_or_else(|| "Run a check for updates first.".to_string())?;
    let artifact = artifact_for(&manifest)
        .map(|(_, item)| item.clone())
        .ok_or_else(|| {
            format!(
                "Release {} has no artifact for this platform.",
                manifest.version
            )
        })?;
    let file_name = safe_artifact_name(&artifact.file)
        .ok_or_else(|| "The manifest names an unsafe artifact file.".to_string())?;
    let target = download_directory().join(file_name);
    let reporter = app.clone();
    let expected = artifact.sha256.clone();
    let total = artifact.size;
    tauri::async_runtime::spawn_blocking(move || {
        emit_progress(&reporter, 0, total, "downloading");
        let written = std::sync::atomic::AtomicU64::new(0);
        download(
            &raw_asset_url(&artifact.file)?,
            &target,
            DOWNLOAD_TIMEOUT,
            || {
                let size = fs::metadata(&target).map(|meta| meta.len()).unwrap_or(0);
                if size > written.load(std::sync::atomic::Ordering::Relaxed) {
                    written.store(size, std::sync::atomic::Ordering::Relaxed);
                    emit_progress(&reporter, size, total, "downloading");
                }
            },
        )?;
        let actual_size = fs::metadata(&target).map(|meta| meta.len()).unwrap_or(0);
        emit_progress(&reporter, actual_size, total, "verifying");
        if let Err(error) = verify_downloaded_artifact(&target, total, &expected) {
            let _ = fs::remove_file(&target);
            return Err(format!("{error} The download was discarded."));
        }
        let actual = sha256_of(&target)?;
        let mut status = status_for(
            &manifest,
            Some(target.clone()),
            remembered_signed(&reporter),
        );
        status.state = "ready".into();
        status.message = actual;
        Ok(publish(&reporter, status))
    })
    .await
    .map_err(|error| format!("Update download failed: {error}"))?
}

/// The `.app` bundle a macOS build is running from, or None when the binary was
/// started outside a bundle (a dev build, a raw `target/debug` run). The shape is
/// fixed by the bundle layout: `<Name>.app/Contents/MacOS/<name>`.
fn bundle_path(exe: &Path) -> Option<PathBuf> {
    let contents = exe.parent()?.parent()?;
    let bundle = contents.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    bundle
        .extension()
        .filter(|ext| ext.eq_ignore_ascii_case("app"))?;
    Some(bundle.to_path_buf())
}

/// Whether this copy can be replaced where it sits. A copy in a root-owned folder
/// is not replaceable, and a handoff that starts anyway ends with a closed app and
/// an update that did not happen.
#[cfg(target_os = "macos")]
fn can_replace(bundle: &Path) -> bool {
    let parent = match bundle.parent() {
        Some(parent) => parent,
        None => return false,
    };
    let probe = parent.join(format!(".squid-replace-{}", std::process::id()));
    match fs::File::create(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// The macOS handoff: wait for this process to quit, then replace the bundle with
/// the one inside the downloaded disk image and open the new copy. Every failure
/// path ends with `open` on the bundle, so a handoff that cannot finish leaves the
/// previous copy running rather than leaving Squid closed.
#[cfg(target_os = "macos")]
const MACOS_HANDOFF_SCRIPT: &str = r#"#!/bin/sh
if [ "$#" -ne 4 ]; then
  exit 2
fi
pid="$1"
image="$2"
bundle="$3"
log="$4"
while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
mount_base="${TMPDIR:-/tmp}"
mount="$mount_base/Squid Updates/mount.$$"
mkdir -p "${mount%/*}"
if ! /usr/bin/hdiutil attach -nobrowse -readonly -mountpoint "$mount" "$image" >>"$log" 2>&1; then
  echo "mount failed" >>"$log"
  /usr/bin/open "$bundle"
  exit 1
fi
status=0
if ! /usr/bin/ditto "$mount/Squid.app" "$bundle.new" >>"$log" 2>&1; then
  status=1
else
  # A DMG fetched by a browser carries a quarantine flag, and an app copied out of
  # one is re-assessed on next launch. This build is ad-hoc signed and not notarized,
  # so drop the flag the same way a manual drag out of the image would.
  /usr/bin/xattr -dr com.apple.quarantine "$bundle.new" 2>/dev/null
  if mv "$bundle" "$bundle.old" >>"$log" 2>&1 && mv "$bundle.new" "$bundle" >>"$log" 2>&1; then
    /bin/rm -rf "$bundle.old"
  else
    status=1
    [ -d "$bundle.old" ] && [ ! -d "$bundle" ] && mv "$bundle.old" "$bundle" >>"$log" 2>&1
    /bin/rm -rf "$bundle.new"
  fi
fi
/usr/bin/hdiutil detach "$mount" -quiet >>"$log" 2>&1
[ "$status" -eq 0 ] || echo "handoff failed; reopening the previous copy" >>"$log"
/usr/bin/open "$bundle"
exit "$status"
"#;

/// The Windows handoff: wait for this process to exit, run the installer silently,
/// then start the copy the installer wrote. The installer refuses to overwrite a
/// running EXE, so the wait is the whole point of the script.
///
/// The pid, installer and log paths are written into the script rather than passed
/// after `/C`: `cmd.exe` sees one quoted argument, the script path, and cannot strip
/// the quotes from a path containing spaces.
#[cfg(any(target_os = "windows", test))]
fn windows_handoff(pid: u32, installer: &Path, log: &Path) -> String {
    format!(
        r#"@echo off
setlocal EnableExtensions DisableDelayedExpansion
set "WAIT_FOR={pid}"
set "INSTALLER={installer}"
set "LOG={log}"
echo handoff started %DATE% %TIME% >> "%LOG%"
set /a TRIES=0
:waitloop
tasklist /FI "PID eq %WAIT_FOR%" /NH /FO CSV 2>nul | find /I "squid-desktop.exe" >nul || goto install
set /a TRIES+=1
if %TRIES% LSS 100 (ping -n 2 127.0.0.1 >nul & goto waitloop)
:install
rem The installer writes its own directory to the registry; fall back to its default.
set "TARGET=%LOCALAPPDATA%\Programs\Squid\squid-desktop.exe"
for /f "tokens=1,2,*" %%a in ('reg query "HKCU\Software\Squid" /v InstallDirectory 2^>nul ^| find "InstallDirectory"') do set "TARGET=%%c\squid-desktop.exe"
start /wait "" "%INSTALLER%" /S
if errorlevel 1 echo installer exited with %ERRORLEVEL% >> "%LOG%"
if exist "%TARGET%" (
  start "" "%TARGET%"
) else (
  echo target missing: %TARGET% >> "%LOG%"
)
"#,
        pid = pid,
        installer = installer.display(),
        log = log.display(),
    )
}

/// Write a handoff script and start it detached, so it is still alive when this
/// process has exited. macOS passes its paths as arguments; Windows writes them
/// into the generated script and gives `cmd.exe` only the script path.
fn spawn_handoff(name: &str, script: &str, arguments: &[&OsStr]) -> Result<(), String> {
    let path = download_directory().join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let _ = fs::remove_file(&path);
    fs::write(&path, script).map_err(|error| error.to_string())?;
    #[cfg(target_os = "windows")]
    let mut command = {
        let _ = arguments;
        // One quoted script path after `/C`, with the parameters already in the
        // script. More than one quoted token makes cmd.exe strip the first and last
        // quote from a path containing spaces.
        let mut command = crate::process::command("cmd.exe");
        command.args(["/D", "/C"]).arg(&path);
        command
    };
    #[cfg(not(target_os = "windows"))]
    let mut command = crate::process::command("/bin/sh");
    #[cfg(not(target_os = "windows"))]
    command.arg(&path).args(arguments);
    command
        .spawn()
        .map_err(|error| format!("Could not start the updater: {error}"))?;
    Ok(())
}

fn quit_for_update(app: &AppHandle) {
    let app = app.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(600));
        crate::QUITTING.store(true, std::sync::atomic::Ordering::SeqCst);
        app.exit(0);
    });
}

#[cfg(not(target_os = "windows"))]
fn open_artifact(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        crate::process::command("/usr/bin/open")
            .arg(path)
            .status()
            .map_err(|error| format!("Could not open the update: {error}"))?;
    }
    #[cfg(target_os = "windows")]
    {
        crate::process::command("cmd.exe")
            .args(["/C", "start", "", &path.to_string_lossy()])
            .status()
            .map_err(|error| format!("Could not open the update: {error}"))?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        crate::process::command("xdg-open")
            .arg(path)
            .status()
            .map_err(|error| format!("Could not open the update: {error}"))?;
    }
    Ok(())
}

#[tauri::command]
pub async fn update_install(app: AppHandle) -> Result<String, String> {
    let status = app
        .state::<UpdateState>()
        .status
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .filter(|status| status.state == "ready")
        .ok_or_else(|| "Download and verify an update first.".to_string())?;
    let path = status
        .path
        .clone()
        .ok_or_else(|| "Download and verify an update first.".to_string())?;
    let expected_sha256 = status.sha256.clone();
    let expected_size = status.size;
    tauri::async_runtime::spawn_blocking(move || {
        let artifact = PathBuf::from(&path);
        let log = download_directory().join("handoff.log");
        let pid = std::process::id();

        if let Err(error) = verify_downloaded_artifact(&artifact, expected_size, &expected_sha256) {
            let _ = fs::remove_file(&artifact);
            return Err(format!(
                "The downloaded update no longer matches the manifest. It was discarded: {error}"
            ));
        }

        #[cfg(target_os = "macos")]
        {
            let exe = std::env::current_exe().map_err(|error| error.to_string())?;
            if let Some(bundle) = bundle_path(&exe) {
                if !can_replace(&bundle) {
                    let folder = bundle
                        .parent()
                        .map_or_else(|| "its folder".to_string(), |parent| {
                            parent.to_string_lossy().to_string()
                        });
                    return Err(format!(
                        "Squid cannot replace itself in {folder}. Open the downloaded installer to update by hand."
                    ));
                }
                let pid_argument = pid.to_string();
                spawn_handoff(
                    "Squid-update.sh",
                    MACOS_HANDOFF_SCRIPT,
                    &[
                        OsStr::new(&pid_argument),
                        artifact.as_os_str(),
                        bundle.as_os_str(),
                        log.as_os_str(),
                    ],
                )?;
                quit_for_update(&app);
                return Ok(path);
            }
        }
        #[cfg(target_os = "windows")]
        {
            let script = windows_handoff(pid, &artifact, &log);
            spawn_handoff("Squid-update.cmd", &script, &[])?;
            quit_for_update(&app);
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            open_artifact(&artifact)?;
        }
        #[cfg(target_os = "macos")]
        open_artifact(&artifact)?;
        Ok(path)
    })
    .await
    .map_err(|error| format!("Update install failed: {error}"))?
}

#[tauri::command]
pub fn update_clear(app: AppHandle) {
    let downloaded = app
        .state::<UpdateState>()
        .status
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
        .and_then(|status| status.path);
    if let Some(path) = downloaded {
        let artifact = PathBuf::from(path);
        let is_download = artifact.parent() == Some(download_directory().as_path())
            && artifact
                .file_name()
                .and_then(OsStr::to_str)
                .and_then(safe_artifact_name)
                .is_some();
        if is_download {
            let _ = fs::remove_file(artifact);
        }
    }
    // Discarding is the user saying no to this notice, so the remembered copy goes
    // with it; otherwise the banner would be back on the next launch.
    if let Some(path) = notice_path(&app) {
        let _ = fs::remove_file(path);
    }
    let _ = app.emit("update://status", serde_json::Value::Null);
}

/// The tray row a known newer release should advertise, so an update is reachable
/// without opening a window.
pub fn tray_title(app: &AppHandle) -> Option<String> {
    let status = app
        .state::<UpdateState>()
        .status
        .lock()
        .ok()
        .and_then(|guard| guard.clone())?;
    matches!(status.state.as_str(), "available" | "ready").then(|| {
        let locale = squid_core::Locale::detect(&Settings::load().0);
        if locale == squid_core::Locale::Zh {
            format!("发现新版本 {}", status.available_version)
        } else {
            format!("Update available: {}", status.available_version)
        }
    })
}

pub fn spawn_startup_check(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if !load_prefs().update_check_enabled {
            return;
        }
        if manifest_url().is_empty() || !update_check_due(CHECK_INTERVAL) {
            return;
        }
        note_update_check();
        let outcome = update_check(app.clone()).await;
        if matches!(outcome.status.state.as_str(), "available" | "ready") {
            crate::sync_tray(&app, squid_core::Locale::detect(&Settings::load().0));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `set_var` is process-wide and tests run in parallel, so anything that reads
    /// or writes the feed override has to hold this.
    fn feed_guard() -> std::sync::MutexGuard<'static, ()> {
        static FEED: std::sync::Mutex<()> = std::sync::Mutex::new(());
        FEED.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    const SAMPLE: &str = r#"{
      "schema": 1,
      "version": "0.2.0",
      "date": "2026-11-03",
      "notes": "Uninstall leftovers and context menu fixes.",
      "artifacts": {
        "macos": { "file": "Squid-0.2.0-macOS-universal.dmg", "sha256": "f5c9080b6f12c48a68948ee342f2d5f8151f1fd528613d15e9ee265c8c37d666", "size": 55113440 },
        "windows": { "file": "Squid-Setup-0.2.0-win-x64.exe", "sha256": "d30ee58a6a99d589363414a2d9b53a7d3d6a4f22068780a12e4d9dea3cb9005c", "size": 24358144 },
        "linux": { "file": "Squid.AppImage", "sha256": "0000000000000000000000000000000000000000000000000000000000000000", "size": 1 }
      }
    }"#;

    /// Generated with the same ed25519 primitive the publisher uses; the seed is
    /// 0x01..=0x20 so the key can be reproduced from `docs/RELEASE.md`.
    const TEST_PUBKEY: &str = "79b5562e8fe654f94078b112e8a98ba7901f853ae695bed7e0e3910bad049664";
    const TEST_SIGNATURE: &str =
        "kX0q0VpEMPjRT370qpASNVhgC4JBb25YXTsuXc9m3GfSIxPZdFX2W2E4rH5oS1/Fjqy6/iOvqy3YECsWlkJSCg==";
    const SIGNED_MANIFEST: &str = r#"{
  "schema": 1,
  "version": "0.2.0",
  "date": "2026-11-03",
  "notes": "Uninstall leftovers and context menu fixes.",
  "artifacts": {
    "macos": {
      "file": "Squid-0.2.0-macOS-universal.dmg",
      "sha256": "f5c9080b6f12c48a68948ee342f2d5f8151f1fd528613d15e9ee265c8c37d666",
      "size": 55113440
    },
    "windows": {
      "file": "Squid-Setup-0.2.0-win-x64.exe",
      "sha256": "d30ee58a6a99d589363414a2d9b53a7d3d6a4f22068780a12e4d9dea3cb9005c",
      "size": 24358144
    },
    "linux": {
      "file": "Squid.AppImage",
      "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
      "size": 1
    }
  }
}"#;

    /// A remembered notice, at the two states worth carrying across a launch.
    fn notice(state: &str, available: &str, path: Option<&str>) -> UpdateStatus {
        UpdateStatus {
            state: state.to_string(),
            current_version: "0.1.12".into(),
            available_version: available.into(),
            file_name: format!("Squid-{available}-macOS-universal.dmg"),
            size: 1,
            sha256: "0".repeat(64),
            notes: String::new(),
            date: "2026-12-01".into(),
            path: path.map(str::to_string),
            message: String::new(),
            feed_url: "https://forge/api/raw/mula/nex_squid/releases/squid-update.json".into(),
            signed: true,
            artifact_key: "macos".into(),
        }
    }

    /// The whole point of remembering a notice is that the next launch still shows
    /// it; everything else here is about what the next launch may have invalidated.
    #[test]
    fn a_notice_for_a_release_still_ahead_survives_the_launch() {
        let revived = revive_notice(notice("available", "0.2.0", None), "0.1.12").unwrap();
        assert_eq!(revived.state, "available");
        assert_eq!(revived.available_version, "0.2.0");
        // The remembered `current_version` is the version that asked, not the one
        // answering now, so an old file must not report the old build as running.
        assert_eq!(revived.current_version, "0.1.12");
    }

    #[test]
    fn an_installed_release_stops_being_announced() {
        // The user updated, the app restarted, and the notice still says 0.2.0 is
        // available. Without this rule the banner offers the version already running.
        assert!(revive_notice(notice("ready", "0.2.0", None), "0.2.0").is_none());
        assert!(revive_notice(notice("ready", "0.2.0", None), "0.3.0").is_none());
    }

    #[test]
    fn a_ready_notice_without_its_installer_downgrades_rather_than_lying() {
        // `ready` promises a verified file in a temporary folder the system may empty
        // while Squid is closed, so the claim only holds while the file is there.
        let missing = revive_notice(
            notice(
                "ready",
                "0.2.0",
                Some("/tmp/definitely-not-here-9f3c21.dmg"),
            ),
            "0.1.12",
        )
        .unwrap();
        assert_eq!(
            missing.state, "available",
            "cannot offer an install it cannot do"
        );
        assert_eq!(missing.path, None);
        assert_eq!(
            missing.available_version, "0.2.0",
            "the release is still news"
        );

        let on_disk = std::env::temp_dir().join("squid-notice-test-9f3c21.dmg");
        fs::write(&on_disk, b"installer").unwrap();
        let kept = revive_notice(
            notice("ready", "0.2.0", Some(on_disk.to_str().unwrap())),
            "0.1.12",
        )
        .unwrap();
        let _ = fs::remove_file(&on_disk);
        assert_eq!(
            kept.state, "ready",
            "a real verified download stays installable"
        );
        assert_eq!(kept.path.as_deref(), on_disk.to_str());
    }

    /// `restore_notice` reads back whatever an earlier run wrote, so the JSON on
    /// disk is a real contract: the field names are what the frontend and the file
    /// both see, and a missing key must not fail the read.
    #[test]
    fn a_remembered_notice_survives_its_own_json() {
        let remembered = notice(
            "ready",
            "0.2.0",
            Some("/tmp/Squid-0.2.0-macOS-universal.dmg"),
        );
        let text = serde_json::to_string(&remembered).unwrap();
        let read_back: UpdateStatus = serde_json::from_str(&text).unwrap();
        assert_eq!(read_back.state, remembered.state);
        assert_eq!(read_back.available_version, remembered.available_version);
        assert_eq!(read_back.file_name, remembered.file_name);
        assert_eq!(read_back.path, remembered.path);
        assert_eq!(read_back.sha256, remembered.sha256);
        assert_eq!(read_back.size, remembered.size);
        assert!(read_back.signed);
        assert_eq!(read_back.artifact_key, "macos");
        // The names on disk are the camelCase ones the frontend already uses.
        assert!(text.contains("\"availableVersion\""));
        assert!(text.contains("\"artifactKey\""));
    }

    #[test]
    fn a_higher_version_is_newer() {
        assert!(version_is_newer("0.2.0", "0.1.9"));
        assert!(version_is_newer("0.10.0", "0.9.9"));
        assert!(!version_is_newer("0.1.9", "0.2.0"));
        assert!(!version_is_newer("0.2.0", "0.2.0"));
        assert!(!version_is_newer("0.2.0 ", "0.2.0"));
        assert!(!version_is_newer("v0.2.0", "0.2.0"));
        assert!(version_is_newer("0.2.1", "0.2"));
        assert!(version_is_newer("1.0", "0.99.99"));
    }

    #[test]
    fn a_prerelease_sorts_below_its_release() {
        assert!(version_is_newer("0.2.0", "0.2.0-beta.2"));
        assert!(!version_is_newer("0.2.0-beta.2", "0.2.0"));
        assert!(version_is_newer("0.2.0-beta.10", "0.2.0-beta.2"));
        assert!(version_is_newer("0.2.0-beta.2", "0.2.0-beta"));
        assert!(!version_is_newer("0.2.0+build.9", "0.2.0"));
        assert!(!version_is_newer("0.2.0", "0.2.0+build.9"));
    }

    #[test]
    fn the_manifest_names_an_artifact_per_platform() {
        let manifest = parse_manifest(SAMPLE).unwrap();
        assert_eq!(manifest.artifacts.len(), 3);
        assert_eq!(
            manifest.artifacts["macos"].file,
            "Squid-0.2.0-macOS-universal.dmg"
        );
        assert_eq!(
            artifact_for(&manifest).map(|(key, _)| key),
            Some(platform_key().to_string())
        );
    }

    fn windows_manifest() -> ReleaseManifest {
        parse_manifest(
            &SAMPLE.replace(
                "\"linux\":",
                "\"windows-arm64\": { \"file\": \"Squid-Setup-0.2.0-win-arm64.exe\", \"sha256\": \"d30ee58a6a99d589363414a2d9b53a7d3d6a4f22068780a12e4d9dea3cb9005c\", \"size\": 23116800 },\n        \"linux\":",
            ),
        )
        .expect("manifest carrying both windows artifacts")
    }

    #[test]
    fn an_arm64_windows_build_prefers_its_native_installer() {
        let cases = [
            ("windows", "aarch64", "Squid-Setup-0.2.0-win-arm64.exe"),
            ("windows", "x86_64", "Squid-Setup-0.2.0-win-x64.exe"),
            ("macos", "aarch64", "Squid-0.2.0-macOS-universal.dmg"),
            ("linux", "aarch64", "Squid.AppImage"),
        ];
        let manifest = windows_manifest();
        for (platform, arch, expected) in cases {
            let (key, artifact) = select_artifact(&manifest, platform, arch)
                .unwrap_or_else(|| panic!("{platform}/{arch}"));
            assert_eq!(artifact.file, expected, "{platform}/{arch} chose {key}");
        }
        // An unknown operating system never borrows another one's artifact.
        assert!(select_artifact(&windows_manifest(), "freebsd", "aarch64").is_none());
    }

    #[test]
    fn an_arm64_windows_build_falls_back_to_x64_alone() {
        // A feed published before ARM64 packaging still serves an ARM64 machine.
        let manifest = parse_manifest(SAMPLE).unwrap();
        let (key, artifact) = select_artifact(&manifest, "windows", "aarch64").unwrap();
        assert_eq!(key, "windows");
        assert!(artifact.file.ends_with("-win-x64.exe"));
        // And the candidate list is what the "no artifact" message quotes.
        assert_eq!(
            artifact_keys_for("windows", "aarch64"),
            vec!["windows-arm64".to_string(), "windows".to_string()]
        );
        assert_eq!(artifact_keys_for("macos", "aarch64"), vec!["macos"]);
    }

    #[test]
    fn a_signed_manifest_is_trusted_only_by_a_build_with_the_key() {
        let key = key_from_hex(TEST_PUBKEY)
            .expect("test key")
            .expect("usable test key");
        // The signature covers the exact bytes below, so an edit to one of them
        // breaks this test rather than passing for the wrong reason.
        assert!(verify_against(Some(&key), SIGNED_MANIFEST, Some(TEST_SIGNATURE)).unwrap());
        // A build with no baked key cannot judge authenticity, and says so.
        assert!(
            !verify_against(None, SIGNED_MANIFEST, None).unwrap(),
            "an unsigned feed must be reported as unsigned, not trusted"
        );
        // A build that does have a key refuses an unsigned feed outright.
        let error = verify_against(Some(&key), SIGNED_MANIFEST, None).unwrap_err();
        assert!(error.contains("squid-update.sig"), "{error}");
    }

    #[test]
    fn an_unusable_key_is_an_error_and_never_a_silent_fallback() {
        // Three distinct states, because collapsing "unusable" into "absent" would
        // turn a signed channel into an unsigned one while the UI still claimed the
        // build verifies signatures.
        assert!(key_from_hex("").unwrap().is_none(), "absent");
        assert!(key_from_hex(TEST_PUBKEY).unwrap().is_some(), "usable");
        // Not 32 bytes of hex.
        assert!(key_from_hex("deadbeef").unwrap_err().contains("32 bytes"));
        // 32 bytes that decode to no curve point: y = 2 has no x on this curve.
        let error = key_from_hex(&format!("02{}", "00".repeat(31))).unwrap_err();
        assert!(error.contains("ed25519"), "{error}");
        // And a build with genuinely no key reports unsigned instead of failing.
        assert!(!verify_against(None, SIGNED_MANIFEST, None).unwrap());
    }

    #[test]
    fn a_signed_manifest_cannot_be_edited() {
        let key = key_from_hex(TEST_PUBKEY).unwrap().unwrap();
        let edited = SIGNED_MANIFEST.replace("\"version\": \"0.2.0\"", "\"version\": \"9.9.9\"");
        assert_ne!(edited, SIGNED_MANIFEST);
        assert!(verify_against(Some(&key), &edited, Some(TEST_SIGNATURE)).is_err());

        let swapped = SIGNED_MANIFEST.replace("Squid-0.2.0-macOS-universal.dmg", "Evil.dmg");
        assert!(verify_against(Some(&key), &swapped, Some(TEST_SIGNATURE)).is_err());

        let garbage = TEST_SIGNATURE.replace("kX0", "Kx0");
        assert!(verify_against(Some(&key), SIGNED_MANIFEST, Some(&garbage)).is_err());
    }

    #[test]
    fn the_signature_lives_next_to_the_manifest() {
        let _feed = feed_guard();
        std::env::set_var(
            ENV_MANIFEST_URL,
            "https://git.example.test/mula/nex_squid/raw/branch/releases/squid-update.json",
        );
        assert_eq!(
            signature_url().unwrap(),
            "https://git.example.test/mula/nex_squid/raw/branch/releases/squid-update.sig"
        );
        std::env::remove_var(ENV_MANIFEST_URL);
        // Without the override the signature still sits beside whichever feed this
        // build was compiled against, wherever that points.
        assert!(signature_url().unwrap().ends_with("/squid-update.sig"));
    }

    #[test]
    fn a_missing_or_malformed_hash_is_rejected() {
        let truncated = SAMPLE.replace(
            "\"sha256\": \"d30ee58a6a99d589363414a2d9b53a7d3d6a4f22068780a12e4d9dea3cb9005c\"",
            "\"sha256\": \"deadbeef\"",
        );
        assert!(parse_manifest(&truncated).is_err());
        assert!(parse_manifest(r#"{"schema":1,"version":"","artifacts":{}}"#).is_err());
        assert!(parse_manifest("not json").is_err());
    }

    #[test]
    fn artifact_names_stay_inside_the_release_directory() {
        for safe in ["Squid.dmg", "Squid-Setup_0.2.0.exe", "a.b_c-1.AppImage"] {
            assert_eq!(safe_artifact_name(safe), Some(safe));
        }
        for unsafe_name in [
            "",
            ".",
            "..",
            "../Squid.dmg",
            "folder/Squid.dmg",
            r"folder\Squid.dmg",
            "/tmp/Squid.dmg",
            "Squid dmg",
            "Squid.dmg;rm",
            "Squid'$(whoami)",
            "Squid%TEMP%.dmg",
            "Squid\n.dmg",
            " Squid.dmg",
            "Squid.dmg ",
            "Squid.dmg.",
            "CON",
            "NUL.txt",
            "COM1",
            "LPT9.log",
        ] {
            assert_eq!(safe_artifact_name(unsafe_name), None, "{unsafe_name:?}");
        }
        let traversal = SAMPLE.replace("Squid-0.2.0-macOS-universal.dmg", "../Squid.dmg");
        assert!(parse_manifest(&traversal).is_err());
        let empty = SAMPLE.replace("\"size\": 55113440", "\"size\": 0");
        assert!(parse_manifest(&empty).is_err());
    }

    #[test]
    fn only_the_supported_schema_is_accepted() {
        for schema in [0, 2, 9] {
            let manifest = SAMPLE.replace("\"schema\": 1", &format!("\"schema\": {schema}"));
            let error = parse_manifest(&manifest).unwrap_err();
            assert!(error.contains("schema"), "{error}");
        }
        assert!(parse_manifest(SAMPLE).is_ok());
    }

    #[test]
    fn a_bundled_binary_finds_its_app_bundle() {
        let exe = Path::new("/Applications/Squid.app/Contents/MacOS/squid-desktop");
        assert_eq!(
            bundle_path(exe),
            Some(PathBuf::from("/Applications/Squid.app"))
        );
    }

    #[test]
    fn a_binary_outside_a_bundle_has_no_bundle_to_replace() {
        // `target/debug/squid-desktop` and a relocated executable must not be
        // mistaken for an installed copy, because the handoff would then replace
        // nothing.
        assert_eq!(
            bundle_path(Path::new("/repo/target/debug/squid-desktop")),
            None
        );
        assert_eq!(bundle_path(Path::new("/tmp/squid-desktop")), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_macos_handoff_waits_for_this_process_before_it_touches_the_bundle() {
        let script = MACOS_HANDOFF_SCRIPT;
        assert!(
            script.contains("pid=\"$1\""),
            "the script lost its pid argument"
        );
        assert!(!script.contains("/Applications/Squid.app"));
        // The wait must come before any write to the bundle, or the copy races the
        // running executable.
        let wait = script.find("kill -0 \"$pid\"").expect("no wait loop");
        let replace = script
            .find("mv \"$bundle\" \"$bundle.old\"")
            .expect("no swap");
        assert!(wait < replace);
        // A failed mount or copy still reopens the old copy: an update attempt must
        // never end with Squid simply gone.
        assert_eq!(script.matches("/usr/bin/open \"$bundle\"").count(), 2);
        assert!(script.contains("hdiutil attach"));
        assert!(script.contains("hdiutil detach"));
    }

    #[test]
    fn the_windows_handoff_installs_only_after_this_process_is_gone() {
        let script = windows_handoff(
            1234,
            Path::new(
                r"C:\Users\me\AppData\Local\Temp\Squid Updates\Squid-Setup-0.1.16-win-x64.exe",
            ),
            Path::new(r"C:\Users\me\AppData\Local\Temp\Squid Updates\handoff.log"),
        );
        assert!(
            script.contains("set \"WAIT_FOR=1234\""),
            "the script lost our pid"
        );
        assert!(
            script.contains("Squid-Setup-0.1.16-win-x64.exe"),
            "the script lost the installer path"
        );
        assert!(!script.contains(r"C:\Users\me\Squid-Setup.exe"));
        let wait = script
            .find("tasklist /FI \"PID eq %WAIT_FOR%\"")
            .expect("no wait");
        let install = script
            .find("\"%INSTALLER%\" /S")
            .expect("no silent install");
        assert!(wait < install);
        assert!(script.contains("start \"\" \"%TARGET%\""), "never restarts");
    }

    #[test]
    fn the_windows_handoff_passes_only_the_script_path() {
        let mut command = crate::process::command("cmd.exe");
        command
            .args(["/D", "/C"])
            .arg(r"C:\Users\me\AppData\Local\Temp\Squid Updates\Squid-update.cmd");
        let arguments: Vec<_> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            arguments.len(),
            3,
            "cmd must receive no extra quoted tokens"
        );
        assert_eq!(arguments[0], "/D");
        assert_eq!(arguments[1], "/C");
        assert_eq!(
            arguments[2],
            r"C:\Users\me\AppData\Local\Temp\Squid Updates\Squid-update.cmd"
        );
    }

    #[test]
    fn a_silent_windows_install_never_waits_on_a_webview_prompt() {
        let installer = include_str!("../../scripts/windows-installer.nsi");
        let prompt = installer
            .find("MessageBox MB_OK|MB_ICONINFORMATION \"$(webview_missing)\"")
            .expect("the manual install lost its WebView2 warning");
        let before_prompt = &installer[prompt.saturating_sub(240)..prompt];
        assert!(
            before_prompt.contains("${IfNot} ${Silent}"),
            "a silent update would hang on a dialog nobody can dismiss"
        );
        assert!(
            installer.contains("Sleep 800"),
            "the installer can race the terminated process for its EXE"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_a_bundle_in_a_writable_folder_can_be_replaced() {
        let dir = std::env::temp_dir().join(format!("squid-replace-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        assert!(can_replace(&dir.join("Squid.app")));
        // A bundle whose folder does not exist, or cannot be written, must be refused
        // before the app quits rather than after.
        assert!(!can_replace(&dir.join("missing").join("Squid.app")));
        let _ = fs::remove_dir(&dir);
    }

    #[test]
    fn the_status_reports_the_key_it_resolved() {
        // The UI shows this key next to the operating system, so it must be what the
        // ladder actually chose, including the ARM64 fallback to the x64 entry.
        let with_arm = windows_manifest();
        let (key, _) = select_artifact(&with_arm, "windows", "aarch64").unwrap();
        assert_eq!(key, "windows-arm64");
        let (fallback, _) =
            select_artifact(&parse_manifest(SAMPLE).unwrap(), "windows", "aarch64").unwrap();
        assert_eq!(fallback, "windows");
        // A status built on this host reports this host's key, never another one's.
        let status = status_for(&with_arm, None, false);
        assert_eq!(status.artifact_key, platform_key());
        // A manifest with nothing for this platform reports nothing, not a guess.
        assert_eq!(error_status("boom").artifact_key, "");
    }

    #[test]
    fn the_status_names_the_artifact_for_this_platform() {
        let manifest = parse_manifest(SAMPLE).unwrap();
        let status = status_for(&manifest, None, false);
        assert_eq!(status.current_version, current_version());
        assert!(
            matches!(
                status.state.as_str(),
                "available" | "current" | "unavailable"
            ),
            "{:?}",
            status.state
        );
        assert_eq!(status.available_version, "0.2.0");
    }

    #[test]
    fn assets_are_fetched_next_to_the_manifest() {
        let _feed = feed_guard();
        std::env::set_var(
            ENV_MANIFEST_URL,
            "https://git.example.test/mula/nex_squid/raw/branch/releases/squid-update.json",
        );
        assert_eq!(
            raw_asset_url("Squid-Setup-0.2.0-win-x64.exe").unwrap(),
            "https://git.example.test/mula/nex_squid/raw/branch/releases/Squid-Setup-0.2.0-win-x64.exe"
        );
        // The gate applies here too: a name that would escape the release directory
        // never reaches the transport.
        assert!(raw_asset_url("../Squid.dmg").is_err());
        std::env::remove_var(ENV_MANIFEST_URL);
    }

    #[test]
    fn rule_pack_assets_live_next_to_the_installer_manifest() {
        let _feed = feed_guard();
        let directory = "https://git.example.test/mula/nex_squid/raw/branch/releases";
        std::env::set_var(ENV_MANIFEST_URL, format!("{directory}/squid-update.json"));
        assert_eq!(
            intel_manifest_url().unwrap(),
            format!("{directory}/squid-intel.json")
        );
        assert_eq!(
            raw_asset_url(INTEL_SIGNATURE_FILE).unwrap(),
            format!("{directory}/squid-intel.sig")
        );
        assert_eq!(
            raw_asset_url("squid-rules.json").unwrap(),
            format!("{directory}/squid-rules.json")
        );
        std::env::remove_var(ENV_MANIFEST_URL);
    }

    #[test]
    fn the_hash_matches_shasum() {
        let path = std::env::temp_dir().join(format!("squid-sha-{}", std::process::id()));
        fs::write(&path, b"squid").unwrap();
        assert_eq!(
            sha256_of(&path).unwrap(),
            "1d48f84aa257b116c0a7407b64135d007bcb898799e99331ec9a9349002fca4e"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn an_installer_changed_after_download_is_refused() {
        let path = std::env::temp_dir().join(format!("squid-verify-{}", uuid::Uuid::new_v4()));
        fs::write(&path, b"installer bytes").unwrap();
        let digest = sha256_of(&path).unwrap();
        verify_downloaded_artifact(&path, 15, &digest).unwrap();

        let changed = b"installer bytes plus a change";
        fs::write(&path, changed).unwrap();
        let error = verify_downloaded_artifact(&path, 15, &digest).unwrap_err();
        assert!(
            error.contains("size") || error.contains("changed"),
            "{error}"
        );

        let error = verify_downloaded_artifact(&path, changed.len() as u64, &digest).unwrap_err();
        assert!(error.contains("changed after verification"), "{error}");
        let _ = fs::remove_file(path);
    }

    /// The whole channel, offline: a manifest and its artifact served out of a
    /// temporary directory over `file://`, exercising fetch, parse, download, size
    /// check and hash comparison exactly as they run against the real forge.
    #[test]
    fn a_file_served_release_downloads_and_verifies() {
        let _feed = feed_guard();
        let root = std::env::temp_dir().join(format!("squid-update-e2e-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let artifact_name = "Squid-Test.dmg";
        let payload = b"squid update channel payload";
        fs::write(root.join(artifact_name), payload).unwrap();
        let digest = sha256_of(&root.join(artifact_name)).unwrap();
        fs::write(
            root.join("squid-update.json"),
            format!(
                r#"{{"schema":1,"version":"9.9.9","date":"2026-12-13","notes":"e2e","artifacts":{{"{}":{{"file":"{}","sha256":"{}","size":{}}}}}}}"#,
                platform_key(),
                artifact_name,
                digest,
                payload.len()
            ),
        )
        .unwrap();
        std::env::set_var(
            ENV_MANIFEST_URL,
            format!("file://{}/squid-update.json", root.display()),
        );

        let manifest = parse_manifest(&fetch_text(&manifest_url()).unwrap()).unwrap();
        assert_eq!(manifest.version, "9.9.9");
        assert!(version_is_newer(&manifest.version, &current_version()));

        let artifact = manifest.artifacts[platform_key()].clone();
        let target = root.join("downloaded");
        download(
            &raw_asset_url(&artifact.file).unwrap(),
            &target,
            FETCH_TIMEOUT,
            || {},
        )
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), payload);
        assert_eq!(sha256_of(&target).unwrap(), artifact.sha256);

        // A tampered artifact must fail the hash gate, not just the size gate.
        fs::write(root.join(artifact_name), b"tampered content here!!").unwrap();
        download(
            &raw_asset_url(&artifact.file).unwrap(),
            &target,
            FETCH_TIMEOUT,
            || {},
        )
        .unwrap();
        assert_ne!(sha256_of(&target).unwrap(), digest);

        std::env::remove_var(ENV_MANIFEST_URL);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_oversized_document_is_refused() {
        let _feed = feed_guard();
        let root = std::env::temp_dir().join(format!("squid-manifest-cap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let document = root.join("squid-update.json");
        fs::write(&document, "x".repeat(4096)).unwrap();
        // The installer manifest limit is far below those bytes, so the fetch fails
        // before anything is parsed.
        let error = fetch_document(&format!("file://{}", document.display()), 1024).unwrap_err();
        assert!(error.contains("too large"), "{error}");
        assert!(fetch_document(&format!("file://{}", document.display()), 8192).is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    /// Against the real forge: `SQUID_UPDATE_URL=https://host/owner/nex_squid/raw/branch/
    /// releases/squid-update.json cargo test --lib update:: -- --ignored`. Proves the
    /// URL form, the transport and the hash gate all agree with what the publish
    /// script pushed.
    #[test]
    #[ignore = "reaches the network"]
    fn the_configured_feed_parses_and_downloads() {
        let url = manifest_url();
        assert!(!url.is_empty(), "set SQUID_UPDATE_URL to a published feed");
        let text = fetch_text(&url).unwrap();
        // When this build was compiled with a release key, the feed has to carry a
        // signature that verifies; otherwise the check would be integrity only.
        let signature = signature_url().and_then(|candidate| fetch_text(&candidate).ok());
        let signed = verify_manifest(&text, signature.as_deref()).unwrap();
        assert_eq!(signed, public_key().unwrap().is_some());
        let manifest = parse_manifest(&text).unwrap();
        assert!(!manifest.version.trim().is_empty());
        let Some((_, artifact)) = artifact_for(&manifest) else {
            return; // A feed that does not carry this platform is still a valid feed.
        };
        let target = download_directory().join(&artifact.file);
        download(
            &raw_asset_url(&artifact.file).unwrap(),
            &target,
            DOWNLOAD_TIMEOUT,
            || {},
        )
        .unwrap();
        assert_eq!(
            fs::metadata(&target).map(|meta| meta.len()).unwrap_or(0),
            artifact.size,
            "the pushed artifact must match the manifest size"
        );
        assert_eq!(sha256_of(&target).unwrap(), artifact.sha256);
    }

    #[test]
    fn the_runtime_override_wins_over_the_baked_feed() {
        let _guard = feed_guard();
        std::env::set_var(ENV_MANIFEST_URL, "https://example.test/squid-update.json");
        assert_eq!(manifest_url(), "https://example.test/squid-update.json");
        std::env::remove_var(ENV_MANIFEST_URL);
    }
}
