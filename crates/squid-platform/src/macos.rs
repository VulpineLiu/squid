//! macOS adapter: `.app` bundles, sandbox containers, launch services.

use crate::apps::{app_from_bundle_cancellable, discover_bundles};
use crate::{
    AppSource, Device, HardwareInfo, LeftoverRoot, LifecycleReport, Naming, Platform, PlatformId,
    TrashTarget,
};
use rayon::prelude::*;
use serde_json::Value;
use squid_core::progress::CancelToken;
use squid_core::{AppInfo, Category, Result, SquidError, Volume};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Default)]
pub struct MacOs;

const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Versions/A/\
                          Frameworks/LaunchServices.framework/Versions/A/Support/lsregister";
const SYSTEM_PROFILER: &str = "/usr/sbin/system_profiler";

fn run(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        None
    }
}

fn quiet(program: &str, args: &[&str]) {
    let _ = Command::new(program).args(args).output();
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/Users/nobody"))
}

fn root(path: &str) -> PathBuf {
    PathBuf::from(path)
}

pub(crate) fn hardware_info() -> HardwareInfo {
    run(
        SYSTEM_PROFILER,
        &[
            "SPStorageDataType",
            "SPDisplaysDataType",
            "SPNVMeDataType",
            "-json",
        ],
    )
    .map(|json| parse_hardware_info(&json))
    .unwrap_or_default()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

fn number(value: &Value, key: &str) -> u64 {
    let Some(field) = value.get(key) else {
        return 0;
    };
    field
        .as_u64()
        .or_else(|| field.as_str().and_then(|raw| raw.parse().ok()))
        .unwrap_or(0)
}

fn disk_identity(raw: &str) -> (String, String) {
    let raw = raw.trim();
    match raw.split_once(' ') {
        Some((vendor, model)) if vendor.eq_ignore_ascii_case("apple") => {
            ("Apple".into(), model.trim().to_string())
        }
        _ => (String::new(), raw.to_string()),
    }
}

fn physical_disk_size(root: &Value, model: &str) -> u64 {
    if model.is_empty() {
        return 0;
    }
    root.get("SPNVMeDataType")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|controller| controller.get("_items").and_then(Value::as_array))
        .flatten()
        .find(|disk| text(disk, "device_model").eq_ignore_ascii_case(model))
        .map(|disk| number(disk, "size_in_bytes"))
        .unwrap_or(0)
}

fn gpu_model(entry: &Value) -> &str {
    let model = text(entry, "sppci_model");
    if model.is_empty() {
        text(entry, "_name")
    } else {
        model
    }
}

fn parse_hardware_info(json: &str) -> HardwareInfo {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return HardwareInfo::default();
    };
    let mut info = HardwareInfo::default();

    let storage = root.get("SPStorageDataType").and_then(Value::as_array);
    let root_volume = storage
        .into_iter()
        .flatten()
        .find(|entry| text(entry, "mount_point") == "/")
        .or_else(|| {
            storage
                .into_iter()
                .flatten()
                .find(|entry| entry.get("physical_drive").is_some())
        });
    let physical_drive = root_volume
        .and_then(|entry| entry.get("physical_drive"))
        .or_else(|| {
            storage
                .into_iter()
                .flatten()
                .find_map(|entry| entry.get("physical_drive"))
        });
    if let Some(drive) = physical_drive {
        let raw_model = text(drive, "device_name");
        let (vendor, model) = disk_identity(raw_model);
        info.disk_vendor = vendor;
        info.disk_model = model;
        info.disk_bus = text(drive, "protocol").to_string();
        info.disk_size_bytes = physical_disk_size(&root, raw_model);
    }
    if info.disk_size_bytes == 0 {
        info.disk_size_bytes = root_volume
            .map(|entry| number(entry, "size_in_bytes"))
            .unwrap_or(0);
    }

    let displays = root.get("SPDisplaysDataType").and_then(Value::as_array);
    let gpu = displays
        .into_iter()
        .flatten()
        .find(|entry| {
            text(entry, "sppci_device_type") == "spdisplays_gpu" && !gpu_model(entry).is_empty()
        })
        .or_else(|| {
            displays
                .into_iter()
                .flatten()
                .find(|entry| !gpu_model(entry).is_empty())
        });
    if let Some(entry) = gpu {
        let raw_vendor = {
            let vendor = text(entry, "spdisplays_vendor");
            if vendor.is_empty() {
                text(entry, "sppci_vendor")
            } else {
                vendor
            }
        };
        let model = gpu_model(entry);
        info.gpu_vendor = raw_vendor
            .strip_prefix("sppci_vendor_")
            .unwrap_or(raw_vendor)
            .to_string();
        if info.gpu_vendor.is_empty() {
            info.gpu_vendor = model
                .split_whitespace()
                .next()
                .filter(|vendor| vendor.eq_ignore_ascii_case("apple"))
                .map(|_| "Apple".to_string())
                .unwrap_or_default();
        }
        info.gpu_model = model.to_string();
    }

    info
}

impl Platform for MacOs {
    fn id(&self) -> PlatformId {
        PlatformId::MacOS
    }

    fn display_name(&self) -> String {
        "macOS".to_string()
    }

    fn os_version(&self) -> String {
        let product = run("sw_vers", &["-productVersion"]).unwrap_or_default();
        let build = run("sw_vers", &["-buildVersion"]).unwrap_or_default();
        if build.is_empty() {
            format!("macOS {product}")
        } else {
            format!("macOS {product} ({build})")
        }
    }

    fn hardware_model(&self) -> String {
        let model = run("sysctl", &["-n", "hw.model"]).unwrap_or_default();
        let brand = run("sysctl", &["-n", "machdep.cpu.brand_string"]).unwrap_or_default();
        let chips = run("sysctl", &["-n", "hw.perflevel0.physicalcpu"])
            .and_then(|p| {
                run("sysctl", &["-n", "hw.perflevel1.physicalcpu"]).map(|e| format!("{p}P+{e}E"))
            })
            .unwrap_or_default();
        let mut parts = vec![model.clone()];
        if !brand.is_empty() && !model.contains(&brand) {
            parts.push(brand);
        }
        if !chips.is_empty() {
            parts.push(chips);
        }
        parts.join(" · ")
    }

    fn graphics_adapter(&self) -> String {
        run(
            SYSTEM_PROFILER,
            &["SPDisplaysDataType", "-detailLevel", "mini"],
        )
        .map(|text| {
            text.lines()
                .filter_map(|line| {
                    line.trim()
                        .strip_prefix("Chipset Model:")
                        .map(|value| value.trim().to_string())
                        .filter(|value| !value.is_empty())
                })
                .collect::<Vec<_>>()
                .join(" · ")
        })
        .unwrap_or_default()
    }

    fn app_sources(&self) -> Vec<AppSource> {
        let mut sources = vec![
            AppSource {
                dir: root("/Applications"),
                label: "Applications".into(),
                depth: 2,
                system: false,
            },
            AppSource {
                dir: home().join("Applications"),
                label: "User Applications".into(),
                depth: 2,
                system: false,
            },
            AppSource {
                dir: root("/System/Applications"),
                label: "macOS Apps".into(),
                depth: 2,
                system: true,
            },
            AppSource {
                dir: home().join("Library/Application Support/Setapp/Applications"),
                label: "Setapp".into(),
                depth: 1,
                system: false,
            },
            AppSource {
                dir: home().join("Library/Containers/io.playcover.PlayCover/Applications"),
                label: "PlayCover".into(),
                depth: 1,
                system: false,
            },
        ];
        sources.retain(|s| s.dir.is_dir());
        sources
    }

    fn list_apps(&self, cancel: &CancelToken, size_apps: bool) -> Result<Vec<AppInfo>> {
        let running = self.running_executables();
        let mut bundles: Vec<(PathBuf, String)> = Vec::new();
        for source in self.app_sources() {
            for path in discover_bundles(&source.dir, source.depth, cancel) {
                bundles.push((path, source.label.clone()));
            }
            cancel.check()?;
        }
        cancel.check()?;
        let measured: Vec<Option<AppInfo>> = bundles
            .par_iter()
            .map(|(path, source)| {
                app_from_bundle_cancellable(path.clone(), source, &running, size_apps, cancel)
            })
            .collect();
        cancel.check()?;
        let mut apps: Vec<AppInfo> = measured.into_iter().flatten().collect();
        apps.sort_by(|a, b| {
            b.size
                .cmp(&a.size)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        // Flag bundle ids that appear more than once: shared preference files
        // must survive when only one copy goes away.
        let mut counts: std::collections::HashMap<String, usize> = Default::default();
        for app in &apps {
            if let Some(id) = app.bundle_id.as_deref() {
                *counts.entry(id.to_lowercase()).or_insert(0) += 1;
            }
        }
        for app in &mut apps {
            if let Some(id) = app.bundle_id.as_deref() {
                app.has_sibling_install = counts.get(&id.to_lowercase()).copied().unwrap_or(0) > 1;
            }
        }
        Ok(apps)
    }

    fn leftover_roots(&self) -> Vec<LeftoverRoot> {
        let user = |rel: &str, naming: Naming| LeftoverRoot {
            dir: home().join(rel),
            naming,
            deep: false,
            category: Category::Leftovers,
        };
        let system = |abs: &str, naming: Naming| LeftoverRoot {
            dir: root(abs),
            naming,
            deep: false,
            category: Category::Leftovers,
        };
        let candidates = vec![
            user("Library/Application Support", Naming::Either),
            user("Library/Caches", Naming::Either),
            user("Library/Preferences", Naming::BundleId),
            user("Library/Preferences/ByHost", Naming::BundleId),
            user("Library/Saved Application State", Naming::BundleId),
            user("Library/HTTPStorages", Naming::BundleId),
            user("Library/WebKit", Naming::BundleId),
            user("Library/Cookies", Naming::BundleId),
            user("Library/Containers", Naming::BundleId),
            user("Library/Application Scripts", Naming::BundleId),
            user("Library/Group Containers", Naming::GroupContainer),
            user("Library/LaunchAgents", Naming::BundleId),
            user("Library/Logs", Naming::Either),
            user(
                "Library/Application Support/CrashReporter",
                Naming::BundleId,
            ),
            user("Library/PreferencePanes", Naming::AppName),
            user("Library/QuickLook", Naming::AppName),
            user("Library/Services", Naming::AppName),
            user("Library/ScriptingAdditions", Naming::AppName),
            user("Library/Input Methods", Naming::AppName),
            user("Library/Screen Savers", Naming::AppName),
            user("Library/PreferenceBundles", Naming::AppName),
            user("Library/Audio/Plug-Ins/AppleAudioMIDI", Naming::AppName),
            user(".config", Naming::AppName),
            user(".cache", Naming::AppName),
            user(".local/share", Naming::AppName),
            user(".local/state", Naming::AppName),
            system("/Library/LaunchAgents", Naming::BundleId),
            system("/Library/LaunchDaemons", Naming::BundleId),
            system("/Library/Application Support", Naming::Either),
            system("/Library/Caches", Naming::Either),
            system("/Library/Logs", Naming::Either),
            system("/Library/PreferencePanes", Naming::AppName),
            system("/Library/ScriptingAdditions", Naming::AppName),
            system("/Library/QuickLook", Naming::AppName),
            system("/Library/Audio/Plug-Ins/HAL", Naming::AppName),
            system("/Library/Screen Savers", Naming::AppName),
            system("/Library/Internet Plug-Ins", Naming::AppName),
        ];
        candidates.into_iter().filter(|c| c.dir.is_dir()).collect()
    }

    /// Unloading login items and clearing the Launch Services database entry
    /// keeps macOS from resurrecting the app's icon or restarting its helpers.
    fn prepare_uninstall(&self, app: &AppInfo) -> LifecycleReport {
        let mut report = LifecycleReport::default();
        if app.running {
            report
                .warnings
                .push(format!("{} is still running", app.name));
        }

        let Some(bundle_id) = app.bundle_id.as_deref() else {
            return report;
        };
        let uid = unsafe { libc::getuid() };
        let launch_roots = [
            home().join("Library/LaunchAgents"),
            PathBuf::from("/Library/LaunchAgents"),
            PathBuf::from("/Library/LaunchDaemons"),
        ];
        for dir in launch_roots {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                    continue;
                };
                if !name.ends_with(".plist")
                    || !name.to_lowercase().contains(&bundle_id.to_lowercase())
                {
                    continue;
                }
                let label = name.trim_end_matches(".plist");
                let domain = if path.starts_with("/Library/LaunchDaemons") {
                    format!("system/{label}")
                } else {
                    format!("gui/{uid}/{label}")
                };
                if Command::new("launchctl")
                    .args(["bootout", &domain])
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
                {
                    report.stopped_services.push(path.display().to_string());
                }
            }
        }

        if Path::new(LSREGISTER).exists() {
            quiet(LSREGISTER, &["-u", &app.path.to_string_lossy()]);
            report
                .notes
                .push("removed the Launch Services registration".into());
        }
        report
    }

    fn finish_uninstall(&self, app: &AppInfo, _removed: &[PathBuf]) -> LifecycleReport {
        let mut report = LifecycleReport::default();
        // Homebrew-owned apps must be told they are gone, or `brew list` keeps
        // a phantom entry forever.
        if app.path.starts_with("/Applications") || app.path.starts_with("/opt/homebrew") {
            if let Some(cask) = cask_for_bundle(&app.path) {
                quiet("brew", &["uninstall", "--cask", "--force", &cask]);
                report.notes.push(format!("told Homebrew about {cask}"));
            }
        }
        // Receipts make the installer think the app is still present.
        if let Some(bundle_id) = app.bundle_id.as_deref() {
            if let Some(receipts) = run("pkgutil", &["--pkgs"]) {
                for receipt in receipts.lines() {
                    if receipt
                        .to_lowercase()
                        .starts_with(&bundle_id.to_lowercase())
                    {
                        quiet("pkgutil", &["--forget", receipt]);
                        report.notes.push(format!("forgot receipt {receipt}"));
                    }
                }
            }
        }
        quiet("killall", &["-HUP", "cfprefsd"]);
        report
    }

    fn volumes(&self) -> Result<Vec<Volume>> {
        let volumes = crate::volumes::volumes_from_mounts(&crate::volumes::mount_entries());
        if volumes.is_empty() {
            return Err(SquidError::Other("could not read the mount table".into()));
        }
        Ok(volumes)
    }

    fn protected_prefixes(&self) -> Vec<PathBuf> {
        vec![
            PathBuf::from("/System"),
            PathBuf::from("/Library/Apple"),
            home().join("Library/Keychains"),
            home().join("Library/Mail"),
            home().join("Library/Messages"),
            home().join("Library/Photos"),
            home().join("Library/Application Support/MobileSync"),
            home().join("Library/Application Support/CloudDocs"),
            home().join("Library/Containers/com.apple.Safari"),
        ]
    }

    fn running_executables(&self) -> Vec<String> {
        run("ps", &["-axo", "comm="])
            .map(|out| out.lines().map(|l| l.trim().to_string()).collect())
            .unwrap_or_default()
    }

    fn reveal_trash(&self) {
        quiet("open", &[&home().join(".Trash").to_string_lossy()]);
    }

    fn device(&self) -> Device {
        Device::Mac
    }

    fn trash_target(&self) -> TrashTarget {
        let trash = home().join(".Trash");
        if trash.is_dir() {
            TrashTarget::Folder(trash)
        } else {
            TrashTarget::Unreachable
        }
    }

    fn inspect_path(&self, path: &Path) -> Option<String> {
        // Sandboxed containers are owned by containermanagerd; deleting the
        // folder without the metadata file upsets the sandbox service.
        if path
            .join(".com.apple.containermanagerd.metadata.plist")
            .exists()
        {
            return Some("sandboxed container (removing the whole folder is safe)".into());
        }
        if path.starts_with(home().join("Library/Containers")) {
            return Some("inside a sandboxed container".into());
        }
        None
    }
}

/// Ask Homebrew which cask installed this bundle, if any.
fn cask_for_bundle(app_path: &Path) -> Option<String> {
    let out = run("brew", &["list", "--cask", "--versions"])
        .or_else(|| run("/opt/homebrew/bin/brew", &["list", "--cask", "--versions"]))?;
    let stem = app_path
        .file_name()
        .map(|n| n.to_string_lossy().trim_end_matches(".app").to_lowercase())
        .unwrap_or_default();
    for line in out.lines() {
        let name = line.split_whitespace().next()?.to_lowercase();
        if name == stem || stem.contains(&name) || name.contains(&stem) {
            return Some(line.split_whitespace().next()?.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_apple_silicon_storage_and_gpu() {
        let info = parse_hardware_info(
            r#"{
              "SPStorageDataType": [
                {
                  "mount_point": "/System/Volumes/Data",
                  "size_in_bytes": 494384795648,
                  "physical_drive": {
                    "device_name": "APPLE SSD AP0512R",
                    "protocol": "Apple Fabric"
                  }
                },
                {
                  "mount_point": "/",
                  "size_in_bytes": 494384795648,
                  "physical_drive": {
                    "device_name": "APPLE SSD AP0512R",
                    "protocol": "Apple Fabric"
                  }
                }
              ],
              "SPDisplaysDataType": [
                {
                  "_name": "Apple M1 Pro",
                  "spdisplays_vendor": "sppci_vendor_Apple",
                  "sppci_device_type": "spdisplays_gpu",
                  "sppci_model": "Apple M1 Pro"
                }
              ],
              "SPNVMeDataType": [
                {
                  "_items": [
                    {
                      "device_model": "APPLE SSD AP0512R",
                      "size_in_bytes": 500277792768
                    }
                  ]
                }
              ]
            }"#,
        );

        assert_eq!(info.disk_vendor, "Apple");
        assert_eq!(info.disk_model, "SSD AP0512R");
        assert_eq!(info.disk_bus, "Apple Fabric");
        assert_eq!(info.disk_size_bytes, 500_277_792_768);
        assert_eq!(info.gpu_vendor, "Apple");
        assert_eq!(info.gpu_model, "Apple M1 Pro");
        assert_eq!(info.gpu_vram_bytes, 0);
    }

    #[test]
    fn falls_back_to_the_root_volume_size() {
        let info = parse_hardware_info(
            r#"{
              "SPStorageDataType": [
                {
                  "mount_point": "/",
                  "size_in_bytes": 494384795648,
                  "physical_drive": {
                    "device_name": "APPLE SSD AP0512R",
                    "protocol": "Apple Fabric"
                  }
                }
              ],
              "SPDisplaysDataType": [
                {
                  "_name": "Apple M1 Pro",
                  "sppci_vendor": "sppci_vendor_Apple",
                  "sppci_device_type": "spdisplays_gpu"
                }
              ]
            }"#,
        );

        assert_eq!(info.disk_size_bytes, 494_384_795_648);
        assert_eq!(info.gpu_vendor, "Apple");
        assert_eq!(info.gpu_model, "Apple M1 Pro");
    }

    #[test]
    fn invalid_profiler_output_leaves_the_defaults() {
        let info = parse_hardware_info("not json");
        assert!(info.disk_model.is_empty());
        assert!(info.gpu_model.is_empty());
    }
}
