//! Scan CLAP/VST3 instruments and cache results next to settings.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use truce_rack::clap::ClapScanner;
use truce_rack::core::info::PluginCategory;
use truce_rack::core::scanner::PluginScanner;
use truce_rack::vst3::Vst3Scanner;

use crate::model::{PluginFormat, TrackInstrument};

pub const PLUGIN_CACHE_FILE: &str = "plugin_cache.json";

/// JSON stdout of `motif-plugin-host --scan`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScanHelperReport {
    pub entries: Vec<CatalogEntry>,
    #[serde(default)]
    pub errors: Vec<String>,
}

/// Which picker an entry belongs in. CLAP reports this from the descriptor.
/// VST3 uses `IPluginFactory2` subcategories (`Instrument` vs `Fx`); Motif's
/// `classify_candidate` still treats MIDI-capable VST3 as instruments if the
/// scanner left the category as Effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryCategory {
    Instrument,
    Effect,
}

impl Default for EntryCategory {
    /// Missing on cache files written before Phase 2 (effect scanning);
    /// every entry in that older cache was an instrument.
    fn default() -> Self {
        Self::Instrument
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogEntry {
    pub name: String,
    pub vendor: String,
    pub unique_id: String,
    pub format: PluginFormat,
    pub path: PathBuf,
    pub accepts_midi: bool,
    /// Scanner-reported custom editor; confirm after load via the instance.
    #[serde(default)]
    pub has_editor: bool,
    #[serde(default)]
    pub category: EntryCategory,
    /// Packed `(major << 16) | (minor << 8) | patch` from the CLAP descriptor.
    /// VST3 scan leaves this 0; Motif then probes the binary for Vital.
    #[serde(default)]
    pub version: u32,
    /// True when this bundle lives on a yabridge path. Motif must never
    /// `dlopen` it; only `motif-plugin-host` may scan (and later load) it.
    #[serde(default)]
    pub needs_sandbox: bool,
}

impl CatalogEntry {
    pub fn to_instrument(&self) -> TrackInstrument {
        TrackInstrument::Plugin {
            format: self.format,
            unique_id: self.unique_id.clone(),
            name: self.name.clone(),
        }
    }

    pub fn format_badge(&self) -> &'static str {
        self.format.label()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheFile {
    scanned_at_unix: u64,
    extra_paths: Vec<PathBuf>,
    entries: Vec<CatalogEntry>,
}

#[derive(Debug, Clone)]
pub struct PluginCatalog {
    pub entries: Vec<CatalogEntry>,
    pub scanned_at_unix: Option<u64>,
    pub last_error: Option<String>,
    pub extra_paths: Vec<PathBuf>,
}

impl Default for PluginCatalog {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            scanned_at_unix: None,
            last_error: None,
            extra_paths: Vec::new(),
        }
    }
}

impl PluginCatalog {
    pub fn load_or_defaults(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(json) => Self::from_cache_json(&json).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn from_cache_json(json: &str) -> Result<Self, String> {
        let file: CacheFile = serde_json::from_str(json).map_err(|error| error.to_string())?;
        Ok(Self {
            entries: file.entries,
            scanned_at_unix: Some(file.scanned_at_unix),
            last_error: None,
            extra_paths: file.extra_paths,
        })
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        let scanned_at_unix = self.scanned_at_unix.unwrap_or_else(now_unix);
        let file = CacheFile {
            scanned_at_unix,
            extra_paths: self.extra_paths.clone(),
            entries: self.entries.clone(),
        };
        let json = serde_json::to_string_pretty(&file).map_err(|error| error.to_string())?;
        fs::write(path, json).map_err(|error| error.to_string())
    }

    /// Instrument entries only (excludes insert-FX effects).
    pub fn instruments(&self) -> Vec<&CatalogEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.category == EntryCategory::Instrument)
            .collect()
    }

    /// Effect entries only (excludes instruments).
    pub fn effects(&self) -> Vec<&CatalogEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.category == EntryCategory::Effect)
            .collect()
    }

    pub fn instrument_count(&self) -> usize {
        self.instruments().len()
    }

    pub fn effect_count(&self) -> usize {
        self.effects().len()
    }

    /// Look up by identity across both instruments and effects.
    pub fn find(&self, format: PluginFormat, unique_id: &str) -> Option<&CatalogEntry> {
        self.entries
            .iter()
            .find(|entry| entry.format == format && entry.unique_id == unique_id)
    }

    /// Instrument picker search (built-in piano is added by the caller).
    pub fn filtered(&self, query: &str) -> Vec<&CatalogEntry> {
        filter_entries(self.instruments(), query)
    }

    /// Effect picker search (insert FX chain).
    pub fn filtered_effects(&self, query: &str) -> Vec<&CatalogEntry> {
        filter_entries(self.effects(), query)
    }

    /// Full rescan of default OS paths plus `extra_paths`. Populates both
    /// instruments and effects. Native Linux bundles are scanned in-process.
    /// yabridge dirs are scanned only in `motif-plugin-host` so a Wine/bridge
    /// `abort()` cannot kill Motif.
    pub fn rescan(&mut self) {
        let mut entries = Vec::new();
        let mut errors = Vec::new();

        match scan_clap(&[]) {
            Ok(mut found) => entries.append(&mut found),
            Err(error) => errors.push(format!("CLAP: {error}")),
        }
        match scan_vst3(&[]) {
            Ok(mut found) => entries.append(&mut found),
            Err(error) => errors.push(format!("VST3: {error}")),
        }

        let extra = self.extra_paths.clone();
        let mut yabridge_dirs = Vec::new();
        for path in &extra {
            if !path.exists() {
                errors.push(format!("Missing path: {}", path.display()));
                continue;
            }
            if is_yabridge_path(path) {
                push_unique_path(&mut yabridge_dirs, path.clone());
                continue;
            }
            match scan_clap(&[path.clone()]) {
                Ok(mut found) => entries.append(&mut found),
                Err(error) => errors.push(format!("CLAP {}: {error}", path.display())),
            }
            match scan_vst3(&[path.clone()]) {
                Ok(mut found) => entries.append(&mut found),
                Err(error) => errors.push(format!("VST3 {}: {error}", path.display())),
            }
        }

        for dir in default_yabridge_dirs() {
            push_unique_path(&mut yabridge_dirs, dir);
        }

        if !yabridge_dirs.is_empty() {
            match scan_yabridge_out_of_process(&yabridge_dirs) {
                Ok(report) => {
                    entries.extend(report.entries);
                    errors.extend(report.errors);
                }
                Err(error) => errors.push(error),
            }
        }

        dedupe_entries(&mut entries);
        entries.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.format.as_str().cmp(b.format.as_str()))
        });

        self.entries = entries;
        self.scanned_at_unix = Some(now_unix());
        self.last_error = if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        };
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn push_unique_path(dirs: &mut Vec<PathBuf>, path: PathBuf) {
    if !dirs.iter().any(|existing| existing == &path) {
        dirs.push(path);
    }
}

/// True when any path component is `yabridge` (yabridgectl's usual layout).
pub fn is_yabridge_path(path: &Path) -> bool {
    path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("yabridge"))
    })
}

/// User-local yabridge chainloader dirs, when they exist.
pub fn default_yabridge_dirs() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    [".vst3/yabridge", ".clap/yabridge"]
        .into_iter()
        .map(|rel| home.join(rel))
        .filter(|path| path.is_dir())
        .collect()
}

/// Parse `motif-plugin-host --scan` stdout. Used by Motif and tests; never
/// `dlopen`s plugins.
pub fn parse_scan_helper_json(json: &str) -> Result<ScanHelperReport, String> {
    serde_json::from_str(json).map_err(|error| error.to_string())
}

/// Scan CLAP + VST3 at `paths` **including** yabridge chainloaders.
///
/// Must only run inside `motif-plugin-host`. Motif's in-process scanners skip
/// yabridge paths; calling this in the UI process can `abort()` the sketchpad.
pub fn scan_plugin_dirs_unrestricted(paths: &[PathBuf]) -> ScanHelperReport {
    let mut entries = Vec::new();
    let mut errors = Vec::new();
    for path in paths {
        if !path.exists() {
            errors.push(format!("Missing path: {}", path.display()));
            continue;
        }
        match scan_clap_at(path, false) {
            Ok(mut found) => entries.append(&mut found),
            Err(error) => errors.push(format!("CLAP {}: {error}", path.display())),
        }
        match scan_vst3_at(path, false) {
            Ok(mut found) => entries.append(&mut found),
            Err(error) => errors.push(format!("VST3 {}: {error}", path.display())),
        }
    }
    ScanHelperReport { entries, errors }
}

fn motif_plugin_host_bin_name() -> &'static str {
    if cfg!(windows) {
        "motif-plugin-host.exe"
    } else {
        "motif-plugin-host"
    }
}

/// Path to `motif-plugin-host`: `MOTIF_PLUGIN_HOST` or next to the Motif binary.
pub fn motif_plugin_host_path() -> Option<PathBuf> {
    if let Some(from_env) = std::env::var_os("MOTIF_PLUGIN_HOST") {
        let path = PathBuf::from(from_env);
        if path.is_file() {
            return Some(path);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let candidate = dir.join(motif_plugin_host_bin_name());
    candidate.is_file().then_some(candidate)
}

fn scan_yabridge_out_of_process(paths: &[PathBuf]) -> Result<ScanHelperReport, String> {
    let helper = motif_plugin_host_path().ok_or_else(|| {
        String::from(
            "motif-plugin-host not found next to Motif (build with `cargo build --bins`, or set MOTIF_PLUGIN_HOST). Yabridge plugins were not scanned; native plugins were kept.",
        )
    })?;

    let mut cmd = Command::new(&helper);
    super::configure_plugin_host_command(&mut cmd);
    let output = cmd
        .arg("--scan")
        .args(paths)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| {
            format!(
                "failed to start motif-plugin-host ({}): {error}. Native plugins were kept.",
                helper.display()
            )
        })?;

    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(helper_failure_message(&output.status, stderr.trim()));
    }

    let stdout = String::from_utf8(output.stdout).map_err(|error| {
        format!("yabridge scan helper wrote invalid UTF-8 ({error}). Native plugins were kept.")
    })?;
    parse_scan_helper_json(stdout.trim()).map_err(|error| {
        format!("yabridge scan helper returned invalid JSON ({error}). Native plugins were kept.")
    })
}

fn helper_failure_message(status: &std::process::ExitStatus, stderr: &str) -> String {
    let stderr_bit = if stderr.is_empty() {
        String::new()
    } else {
        format!(" {stderr}")
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return format!(
                "yabridge scan helper was killed by signal {signal} (Wine/bridge abort). Native plugins were kept.{stderr_bit}"
            );
        }
    }
    match status.code() {
        Some(code) => {
            format!("yabridge scan helper exited {code}. Native plugins were kept.{stderr_bit}")
        }
        None => format!("yabridge scan helper failed. Native plugins were kept.{stderr_bit}"),
    }
}

/// Classify a scanned plugin as an instrument or effect for Motif's two
/// pickers, or `None` to drop it entirely (note effects / analyzers / tools
/// are out of scope for Phase 2 — neither an instrument voice nor an insert
/// effect).
fn classify_candidate(
    format: PluginFormat,
    category: PluginCategory,
    accepts_midi: bool,
) -> Option<EntryCategory> {
    match format {
        PluginFormat::Clap => match category {
            PluginCategory::Instrument => Some(EntryCategory::Instrument),
            PluginCategory::Effect => Some(EntryCategory::Effect),
            PluginCategory::NoteEffect | PluginCategory::Analyzer | PluginCategory::Tool => None,
        },
        PluginFormat::Vst3 => {
            if accepts_midi || matches!(category, PluginCategory::Instrument) {
                Some(EntryCategory::Instrument)
            } else {
                Some(EntryCategory::Effect)
            }
        }
    }
}

fn filter_entries<'a>(entries: Vec<&'a CatalogEntry>, query: &str) -> Vec<&'a CatalogEntry> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return entries;
    }
    entries
        .into_iter()
        .filter(|entry| {
            entry.name.to_lowercase().contains(&q)
                || entry.vendor.to_lowercase().contains(&q)
                || entry.format.as_str().contains(&q)
        })
        .collect()
}

fn entry_from_info(info: truce_rack::core::info::PluginInfo) -> Option<CatalogEntry> {
    let format = PluginFormat::from_rack_format(info.format)?;
    let category = classify_candidate(format, info.category, info.accepts_midi)?;
    let needs_sandbox = is_yabridge_path(&info.path);
    Some(CatalogEntry {
        name: info.name,
        vendor: info.vendor,
        unique_id: info.unique_id,
        format,
        path: info.path,
        accepts_midi: info.accepts_midi,
        has_editor: info.has_editor,
        category,
        version: info.version,
        needs_sandbox,
    })
}

fn scan_clap(extra_only: &[PathBuf]) -> Result<Vec<CatalogEntry>, String> {
    if extra_only.is_empty() {
        scan_clap_defaults()
    } else {
        let mut all = Vec::new();
        for path in extra_only {
            if is_yabridge_path(path) {
                continue;
            }
            all.extend(scan_clap_at(path, true)?);
        }
        Ok(all)
    }
}

fn scan_vst3(extra_only: &[PathBuf]) -> Result<Vec<CatalogEntry>, String> {
    if extra_only.is_empty() {
        scan_vst3_defaults()
    } else {
        let mut all = Vec::new();
        for path in extra_only {
            if is_yabridge_path(path) {
                continue;
            }
            all.extend(scan_vst3_at(path, true)?);
        }
        Ok(all)
    }
}

fn scan_clap_defaults() -> Result<Vec<CatalogEntry>, String> {
    let scanner = ClapScanner::new();
    let infos = scanner.scan().map_err(|e| e.to_string())?;
    Ok(infos
        .into_iter()
        .filter(|info| !is_yabridge_path(&info.path))
        .filter_map(entry_from_info)
        .collect())
}

fn scan_vst3_defaults() -> Result<Vec<CatalogEntry>, String> {
    let scanner = Vst3Scanner::new();
    let infos = scanner.scan().map_err(|e| e.to_string())?;
    Ok(infos
        .into_iter()
        .filter(|info| !is_yabridge_path(&info.path))
        .filter_map(entry_from_info)
        .collect())
}

fn scan_clap_at(path: &Path, skip_yabridge: bool) -> Result<Vec<CatalogEntry>, String> {
    if skip_yabridge && is_yabridge_path(path) {
        return Ok(Vec::new());
    }
    let scanner = ClapScanner::new();
    let infos = scanner.scan_path(path).map_err(|e| e.to_string())?;
    Ok(infos
        .into_iter()
        .filter(|info| !skip_yabridge || !is_yabridge_path(&info.path))
        .filter_map(entry_from_info)
        .collect())
}

fn scan_vst3_at(path: &Path, skip_yabridge: bool) -> Result<Vec<CatalogEntry>, String> {
    if skip_yabridge && is_yabridge_path(path) {
        return Ok(Vec::new());
    }
    let scanner = Vst3Scanner::new();
    let infos = scanner.scan_path(path).map_err(|e| e.to_string())?;
    Ok(infos
        .into_iter()
        .filter(|info| !skip_yabridge || !is_yabridge_path(&info.path))
        .filter_map(entry_from_info)
        .collect())
}

fn dedupe_entries(entries: &mut Vec<CatalogEntry>) {
    let mut seen = std::collections::HashSet::new();
    entries.retain(|entry| seen.insert((entry.format, entry.unique_id.clone())));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_yabridge_path_matches_component() {
        assert!(is_yabridge_path(Path::new(
            "/home/u/.vst3/yabridge/Serum.vst3"
        )));
        assert!(is_yabridge_path(Path::new(
            "/home/u/.clap/Yabridge/synth.clap"
        )));
        assert!(!is_yabridge_path(Path::new("/home/u/.vst3/Vital.vst3")));
        assert!(!is_yabridge_path(Path::new("/home/u/.clap/Vital.clap")));
    }

    #[test]
    fn needs_sandbox_follows_yabridge_path() {
        assert!(is_yabridge_path(Path::new(
            "/home/u/.vst3/yabridge/Serum.vst3"
        )));
        let native = CatalogEntry {
            name: "Vital".into(),
            vendor: "Vital".into(),
            unique_id: "com.vital".into(),
            format: PluginFormat::Clap,
            path: PathBuf::from("/home/u/.clap/Vital.clap"),
            accepts_midi: true,
            has_editor: true,
            category: EntryCategory::Instrument,
            version: 0,
            needs_sandbox: is_yabridge_path(Path::new("/home/u/.clap/Vital.clap")),
        };
        assert!(!native.needs_sandbox);
        let bridged = CatalogEntry {
            path: PathBuf::from("/home/u/.vst3/yabridge/Serum.vst3"),
            needs_sandbox: is_yabridge_path(Path::new("/home/u/.vst3/yabridge/Serum.vst3")),
            ..native.clone()
        };
        assert!(bridged.needs_sandbox);
    }

    #[test]
    fn needs_sandbox_defaults_false_on_old_cache() {
        let json = r#"{
            "scanned_at_unix": 1,
            "extra_paths": [],
            "entries": [{
                "name": "Vital",
                "vendor": "Vital",
                "unique_id": "com.vital",
                "format": "clap",
                "path": "/home/u/.clap/Vital.clap",
                "accepts_midi": true
            }]
        }"#;
        let catalog = PluginCatalog::from_cache_json(json).expect("legacy cache");
        assert_eq!(catalog.entries.len(), 1);
        assert!(!catalog.entries[0].needs_sandbox);
    }

    #[test]
    fn parse_scan_helper_json_reads_sandbox_entries() {
        let json = r#"{
            "entries": [{
                "name": "Serum",
                "vendor": "Xfer",
                "unique_id": "serum",
                "format": "vst3",
                "path": "/home/u/.vst3/yabridge/Serum.vst3",
                "accepts_midi": true,
                "needs_sandbox": true
            }],
            "errors": []
        }"#;
        let report = parse_scan_helper_json(json).expect("helper json");
        assert_eq!(report.entries.len(), 1);
        assert!(report.entries[0].needs_sandbox);
        assert!(is_yabridge_path(&report.entries[0].path));
        assert!(report.errors.is_empty());
    }

    #[test]
    fn parse_scan_helper_json_rejects_garbage() {
        let err = parse_scan_helper_json("not-json").unwrap_err();
        assert!(!err.is_empty());
    }

    #[test]
    fn vst3_instrument_category_without_midi_is_instrument() {
        assert_eq!(
            classify_candidate(PluginFormat::Vst3, PluginCategory::Instrument, false),
            Some(EntryCategory::Instrument)
        );
        assert_eq!(
            classify_candidate(PluginFormat::Vst3, PluginCategory::Effect, false),
            Some(EntryCategory::Effect)
        );
        assert_eq!(
            classify_candidate(PluginFormat::Vst3, PluginCategory::Effect, true),
            Some(EntryCategory::Instrument)
        );
    }

    #[test]
    fn unrestricted_scan_of_empty_dir_is_empty() {
        let dir =
            std::env::temp_dir().join(format!("motif-empty-plugin-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp scan dir");
        let report = scan_plugin_dirs_unrestricted(&[dir.clone()]);
        let _ = fs::remove_dir_all(&dir);
        assert!(report.entries.is_empty());
        assert!(report.errors.is_empty());
    }
}
