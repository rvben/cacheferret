use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rayon::prelude::*;
use rayon::{Scope, ScopeFifo};
use walkdir::WalkDir;

use crate::catalog::{
    CACHEDIR_TAG, GlobalPath, ProjectKind, global_paths, identify_named_cache,
    identify_project_cache, identify_tagged_cache,
};
use crate::model::{FileIdentity, TreeFingerprint};
use crate::native::Planned;
use crate::rustup::{PinCoverage, ProjectPins};
use crate::{
    CacheCandidate, CacheScope, DiscoveredCache, DiscoveryEvent, DiscoveryOptions, Error,
    ScanReport, ScopeFilter, catalog, default_roots, native, rustup,
};

#[derive(Debug, Clone)]
struct RawCandidate {
    kind: String,
    ecosystem: String,
    scope: CacheScope,
    path: PathBuf,
    label: Option<String>,
    anchor: PathBuf,
    network_restore: bool,
    cleanable: bool,
    minimum_bytes: u64,
}

/// Discover and size every matching cache.
pub fn discover(options: &DiscoveryOptions) -> Result<ScanReport, Error> {
    discover_with_progress(options, |_| {})
}

/// Discover caches while reporting recognized and fully measured entries.
///
/// Events may be emitted concurrently. A `Discovered` event always precedes
/// the corresponding `Measured` or `Skipped` event, and a successful return
/// means every emitted discovery has finished measurement.
pub fn discover_with_progress<F>(
    options: &DiscoveryOptions,
    progress: F,
) -> Result<ScanReport, Error>
where
    F: Fn(DiscoveryEvent) + Sync,
{
    discover_with_progress_prioritized(options, &[], progress)
}

/// Discover caches while measuring previously known paths first.
///
/// Priority paths are untrusted scheduling hints. Every path is recognized
/// against the current catalog, constrained to the requested roots and scope,
/// and measured normally before it appears in the returned report.
pub fn discover_with_progress_prioritized<F>(
    options: &DiscoveryOptions,
    priority_paths: &[PathBuf],
    progress: F,
) -> Result<ScanReport, Error>
where
    F: Fn(DiscoveryEvent) + Sync,
{
    validate_kinds(&options.kinds)?;
    let roots = canonical_project_roots(options)?;
    let wanted: HashSet<&str> = options.kinds.iter().map(String::as_str).collect();
    let wants_kind = |kind: &str| wanted.is_empty() || wanted.contains(kind);
    let includes_global = options.scope.includes(CacheScope::Global);
    let globals = if includes_global {
        global_paths()
    } else {
        Vec::new()
    };
    let scan = Scan {
        wants_kind: &wants_kind,
        progress: &progress,
        protect_days: options.protect_days,
        now: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs()),
        seen: Mutex::default(),
        candidates: Mutex::default(),
        warnings: Mutex::default(),
        pin_files: Mutex::default(),
    };

    // Measurements run first in, first out, so prioritized paths and global
    // caches are measured ahead of what the crawl finds later.
    rayon::scope_fifo(|measuring| {
        if includes_global {
            let scan = &scan;
            measuring.spawn_fifo(move |_| {
                scan.measure_native(native::plan_simulators(scan.wants_kind));
            });
        }
        for path in priority_paths {
            if let Some(raw) =
                prioritized_candidate(path, &roots, &globals, options.scope, &wants_kind)
            {
                scan.dispatch(raw, measuring);
            }
        }
        for global in &globals {
            if wants_kind(global.kind) && is_real_directory(&global.path) {
                scan.dispatch(global_candidate(global), measuring);
            }
        }
        rayon::scope(|crawling| {
            for root in &roots {
                let scan = &scan;
                crawling.spawn(move |crawling| {
                    scan.crawl(root.clone(), root, crawling, measuring);
                });
            }
        });
        // Whether a toolchain is in use depends on the pins of every project,
        // so toolchains are only planned once the crawl is complete.
        if includes_global && wants_kind(rustup::KIND) {
            let pins = scan.project_pins(&roots, &globals, options.scope);
            scan.measure_native(rustup::plan(&pins));
        }
    });

    let mut candidates = into_inner(scan.candidates);
    let mut warnings = into_inner(scan.warnings);
    sort_candidates(&mut candidates);
    warnings.sort();
    Ok(ScanReport {
        candidates,
        warnings,
    })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn into_inner<T>(mutex: Mutex<T>) -> T {
    mutex
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// State shared by the concurrent parts of one scan.
struct Scan<'a> {
    wants_kind: &'a (dyn Fn(&str) -> bool + Sync),
    progress: &'a (dyn Fn(DiscoveryEvent) + Sync),
    protect_days: u64,
    now: u64,
    seen: Mutex<HashSet<PathBuf>>,
    candidates: Mutex<Vec<CacheCandidate>>,
    warnings: Mutex<Vec<String>>,
    /// Where crawled projects pin a Rust toolchain, or would.
    pin_files: Mutex<Vec<PathBuf>>,
}

impl Scan<'_> {
    fn warn(&self, warning: String) {
        (self.progress)(DiscoveryEvent::Warning(warning.clone()));
        lock(&self.warnings).push(warning);
    }

    /// Report a recognized cache and queue its measurement, once per path.
    fn dispatch<'scope>(&'scope self, raw: RawCandidate, measuring: &ScopeFifo<'scope>) {
        let key = raw.path.canonicalize().unwrap_or_else(|_| raw.path.clone());
        if !lock(&self.seen).insert(key) {
            return;
        }
        (self.progress)(DiscoveryEvent::Discovered(discovered_cache(&raw)));
        measuring.spawn_fifo(move |_| {
            let path = raw.path.clone();
            self.finish(path, measure_candidate(raw, self.protect_days, self.now));
        });
    }

    fn finish(&self, path: PathBuf, measured: Option<CacheCandidate>) {
        if let Some(candidate) = measured {
            (self.progress)(DiscoveryEvent::Measured(Box::new(candidate.clone())));
            lock(&self.candidates).push(candidate);
        } else {
            (self.progress)(DiscoveryEvent::Skipped { path });
        }
    }

    /// Report and measure entries that a native tool manages.
    fn measure_native(&self, (planned, warnings): (Vec<Planned>, Vec<String>)) {
        for warning in warnings {
            self.warn(warning);
        }
        for item in &planned {
            (self.progress)(DiscoveryEvent::Discovered(native::discovered(item)));
        }
        planned.into_par_iter().for_each(|item| {
            let path = item.path.clone();
            self.finish(path, native::measure(item, self.protect_days, self.now));
        });
    }

    /// Search one directory for caches, queueing its subdirectories. The search
    /// never follows a symbolic link and never enters a recognized cache.
    fn crawl<'crawl, 'scope: 'crawl>(
        &'scope self,
        directory: PathBuf,
        root: &'crawl Path,
        crawling: &Scope<'crawl>,
        measuring: &'crawl ScopeFifo<'scope>,
    ) {
        let dispatch = |found| {
            for candidate in project_candidates(&directory, found, root, self.wants_kind) {
                self.dispatch(candidate, measuring);
            }
        };
        if let Some(found) = identify_named_cache(&directory) {
            dispatch(found);
            return;
        }
        let warn = |error: std::io::Error| self.warn(format!("{}: {error}", directory.display()));
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) => {
                warn(error);
                // A directory that cannot be listed can still be used by name.
                lock(&self.pin_files).extend(
                    rustup::pin_files_in(&directory).filter(|file| fs::metadata(file).is_ok()),
                );
                return;
            }
        };
        let mut subdirectories = Vec::new();
        let mut may_hold_pins = false;
        let mut tagged = false;
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    warn(error);
                    continue;
                }
            };
            let name = entry.file_name();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    if !is_control_directory(&name) {
                        subdirectories.push(entry.path());
                    }
                }
                Ok(_) if name == CACHEDIR_TAG => tagged = true,
                Ok(_) if rustup::marks_pin_directory(&name) => may_hold_pins = true,
                Ok(_) => {}
                Err(error) => warn(error),
            }
        }
        if tagged && let Some(found) = identify_tagged_cache(&directory) {
            dispatch(found);
            return;
        }
        if may_hold_pins {
            lock(&self.pin_files).extend(rustup::pin_files_in(&directory));
        }
        for subdirectory in subdirectories {
            crawling.spawn(move |crawling| self.crawl(subdirectory, root, crawling, measuring));
        }
    }

    /// Where the toolchain pins that apply to projects under `roots` can be:
    /// next to each project the crawl found and in every directory above, which
    /// rustup also honours. A pin may appear there after the scan.
    fn project_pins(
        &self,
        roots: &[PathBuf],
        globals: &[GlobalPath],
        scope: ScopeFilter,
    ) -> ProjectPins {
        if !scope.includes(CacheScope::Project) {
            return ProjectPins {
                files: Arc::default(),
                coverage: PinCoverage::NotChecked,
            };
        }
        let mut files = std::mem::take(&mut *lock(&self.pin_files));
        drop_downloaded(&mut files, globals);
        let directories: BTreeSet<&Path> = files
            .iter()
            .filter_map(|file| file.parent())
            .chain(roots.iter().map(PathBuf::as_path))
            .flat_map(Path::ancestors)
            .collect();
        let files: Vec<PathBuf> = directories
            .into_iter()
            .flat_map(rustup::pin_files_in)
            .collect();
        let covers_defaults = default_roots()
            .into_iter()
            .filter_map(|default| default.canonicalize().ok())
            .all(|default| roots.iter().any(|root| default.starts_with(root)));
        ProjectPins {
            files: files.into(),
            coverage: if covers_defaults {
                PinCoverage::DefaultRoots
            } else {
                PinCoverage::OnlyScannedRoots
            },
        }
    }
}

/// Remove the files that lie in a store of downloads. Downloaded sources carry
/// pins too, but nobody builds them in place. Other global caches can hold a
/// checkout someone works in, such as a temporary workspace.
fn drop_downloaded(files: &mut Vec<PathBuf>, globals: &[GlobalPath]) {
    let downloads: Vec<PathBuf> = globals
        .iter()
        .filter(|global| global.network_restore)
        .filter_map(|global| global.path.canonicalize().ok())
        .collect();
    files.retain(|file| !downloads.iter().any(|store| file.starts_with(store)));
}

fn is_real_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_dir())
}

fn global_candidate(global: &GlobalPath) -> RawCandidate {
    RawCandidate {
        kind: global.kind.to_owned(),
        ecosystem: global.ecosystem.to_owned(),
        scope: CacheScope::Global,
        path: global.path.clone(),
        label: global.label.clone(),
        anchor: global
            .path
            .parent()
            .map_or_else(|| global.path.clone(), Path::to_path_buf),
        network_restore: global.network_restore,
        cleanable: global.cleanable,
        minimum_bytes: global.minimum_bytes,
    }
}

fn canonical_project_roots(options: &DiscoveryOptions) -> Result<Vec<PathBuf>, Error> {
    if !options.scope.includes(CacheScope::Project) {
        return Ok(Vec::new());
    }
    let mut roots: Vec<PathBuf> = options
        .roots
        .iter()
        .map(|root| {
            let canonical = root
                .canonicalize()
                .map_err(|_| Error::InvalidPath { path: root.clone() })?;
            if !canonical.is_dir() {
                return Err(Error::InvalidPath { path: root.clone() });
            }
            Ok(canonical)
        })
        .collect::<Result<_, _>>()?;
    roots.sort();
    roots.dedup();
    let mut collapsed: Vec<PathBuf> = Vec::with_capacity(roots.len());
    for root in roots {
        if !collapsed.iter().any(|parent| root.starts_with(parent)) {
            collapsed.push(root);
        }
    }
    Ok(collapsed)
}

fn prioritized_candidate<F>(
    path: &Path,
    roots: &[PathBuf],
    globals: &[GlobalPath],
    scope: ScopeFilter,
    wants_kind: &F,
) -> Option<RawCandidate>
where
    F: Fn(&str) -> bool,
{
    if !is_real_directory(path) {
        return None;
    }

    if scope.includes(CacheScope::Global)
        && let Some(global) = globals.iter().find(|global| global.path == path)
        && wants_kind(global.kind)
    {
        return Some(global_candidate(global));
    }

    if !scope.includes(CacheScope::Project) {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    let anchor = roots
        .iter()
        .filter(|root| canonical != **root && canonical.starts_with(root))
        .max_by_key(|root| root.components().count())?;
    let found = identify_project_cache(&canonical)?;
    if !wants_kind(found.kind) {
        return None;
    }
    Some(RawCandidate {
        kind: found.kind.to_owned(),
        ecosystem: found.ecosystem.to_owned(),
        scope: CacheScope::Project,
        path: canonical,
        label: None,
        anchor: anchor.clone(),
        network_restore: found.network_restore,
        cleanable: true,
        minimum_bytes: 0,
    })
}

fn discovered_cache(raw: &RawCandidate) -> DiscoveredCache {
    DiscoveredCache {
        kind: raw.kind.clone(),
        ecosystem: raw.ecosystem.clone(),
        scope: raw.scope,
        path: raw.path.clone(),
        cleanable: raw.cleanable,
    }
}

fn validate_kinds(kinds: &[String]) -> Result<(), Error> {
    if kinds.is_empty() {
        return Ok(());
    }
    let valid: HashSet<&str> = catalog().into_iter().map(|entry| entry.kind).collect();
    if let Some(kind) = kinds.iter().find(|kind| !valid.contains(kind.as_str())) {
        return Err(Error::InvalidInput {
            message: format!("unknown cache kind {kind:?}; run `cacheferret catalog`"),
        });
    }
    Ok(())
}

/// The wanted caches a recognized project cache yields: the cache itself and,
/// for a Cargo target directory, the incremental caches inside it. The walk
/// never descends into a recognized cache, so nested kinds are found here.
fn project_candidates(
    path: &Path,
    found: ProjectKind,
    root: &Path,
    wants_kind: &dyn Fn(&str) -> bool,
) -> Vec<RawCandidate> {
    let candidate = |path: PathBuf, found: ProjectKind| RawCandidate {
        kind: found.kind.to_owned(),
        ecosystem: found.ecosystem.to_owned(),
        scope: CacheScope::Project,
        path,
        label: None,
        anchor: root.to_path_buf(),
        network_restore: found.network_restore,
        cleanable: true,
        minimum_bytes: 0,
    };
    let mut candidates = Vec::new();
    if wants_kind(found.kind) {
        candidates.push(candidate(path.to_path_buf(), found));
    }
    if found.kind == "cargo-target" && wants_kind("cargo-incremental") {
        candidates.extend(
            cargo_incremental_directories(path)
                .into_iter()
                .filter_map(|nested| {
                    identify_project_cache(&nested)
                        .filter(|kind| kind.kind == "cargo-incremental")
                        .map(|kind| candidate(nested, kind))
                }),
        );
    }
    candidates
}

/// `incremental` directories of every profile in a Cargo target directory:
/// `target/<profile>/incremental` and `target/<triple>/<profile>/incremental`.
/// Symbolic links are never followed.
fn cargo_incremental_directories(target: &Path) -> Vec<PathBuf> {
    let real_subdirectories = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect()
    };
    let mut found = Vec::new();
    for child in real_subdirectories(target) {
        for profile in std::iter::once(child.clone()).chain(real_subdirectories(&child)) {
            let incremental = profile.join("incremental");
            if is_real_directory(&incremental) {
                found.push(incremental);
            }
        }
    }
    found.sort();
    found
}

/// Whether age protects a cache from routine cleaning, and why it does not
/// when the kind overrides age.
fn protection(kind: &str, age_days: Option<u64>, protect_days: u64) -> (bool, Option<String>) {
    if kind == "cargo-incremental" {
        return (false, Some(CARGO_INCREMENTAL_NOTE.to_owned()));
    }
    (age_days.is_none_or(|days| days < protect_days), None)
}

/// Incremental state is only a speed-up for the next build of the same code;
/// removing it never changes a build's result. A build in progress is detected
/// through Cargo's own lock when the directory is removed.
const CARGO_INCREMENTAL_NOTE: &str =
    "the next build recreates it; refused while a Cargo build holds the target's lock";

fn is_control_directory(name: &OsStr) -> bool {
    matches!(name.to_str(), Some(".git" | ".hg" | ".svn"))
}

fn sort_candidates(candidates: &mut [CacheCandidate]) {
    candidates.sort_by(|left, right| {
        right
            .bytes
            .cmp(&left.bytes)
            .then_with(|| left.path.cmp(&right.path))
    });
}

fn measure_candidate(raw: RawCandidate, protect_days: u64, now: u64) -> Option<CacheCandidate> {
    let metadata = fs::symlink_metadata(&raw.path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return None;
    }
    let identity = identity(&metadata);
    let measurement = measure_tree(&raw.path);
    if measurement.bytes < raw.minimum_bytes {
        return None;
    }
    let modified_unix = measurement.modified_unix;
    let age_days = modified_unix.map(|modified| now.saturating_sub(modified) / 86_400);
    let (protected, protection_note) = protection(&raw.kind, age_days, protect_days);

    Some(CacheCandidate {
        kind: raw.kind,
        ecosystem: raw.ecosystem,
        scope: raw.scope,
        path: raw.path,
        label: raw.label,
        bytes: measurement.bytes,
        allocated_bytes: measurement.allocated_bytes,
        modified_unix,
        age_days,
        protected,
        protection_note,
        network_restore: raw.network_restore,
        cleanable: raw.cleanable,
        scan_only_reason: None,
        anchor: raw.anchor,
        pin_files: Arc::default(),
        identity,
        tree_fingerprint: measurement.fingerprint,
    })
}

pub(crate) struct TreeMeasurement {
    pub bytes: u64,
    pub allocated_bytes: u64,
    pub modified_unix: Option<u64>,
    pub fingerprint: TreeFingerprint,
}

pub(crate) fn measure_tree(root: &Path) -> TreeMeasurement {
    let mut bytes = 0_u64;
    let mut allocated_bytes = 0_u64;
    let mut entries = 0_u64;
    let mut latest_modified_nanos = None;
    #[cfg(unix)]
    let mut seen_files = HashSet::new();
    for entry in WalkDir::new(root).follow_links(false).into_iter().flatten() {
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        entries = entries.saturating_add(1);
        if metadata.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if seen_files.insert((metadata.dev(), metadata.ino())) {
                    bytes = bytes.saturating_add(metadata.len());
                    allocated_bytes =
                        allocated_bytes.saturating_add(metadata.blocks().saturating_mul(512));
                }
            }
            #[cfg(not(unix))]
            {
                bytes = bytes.saturating_add(metadata.len());
                allocated_bytes = allocated_bytes.saturating_add(metadata.len());
            }
        } else if metadata.is_dir() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                allocated_bytes =
                    allocated_bytes.saturating_add(metadata.blocks().saturating_mul(512));
            }
        }
        if let Ok(modified) = metadata.modified()
            && let Ok(since_epoch) = modified.duration_since(UNIX_EPOCH)
        {
            latest_modified_nanos = Some(
                latest_modified_nanos.map_or(since_epoch.as_nanos(), |old: u128| {
                    old.max(since_epoch.as_nanos())
                }),
            );
        }
    }
    TreeMeasurement {
        bytes,
        allocated_bytes,
        modified_unix: latest_modified_nanos.map(|nanos| (nanos / 1_000_000_000) as u64),
        fingerprint: TreeFingerprint {
            bytes,
            allocated_bytes,
            entries,
            latest_modified_nanos,
        },
    }
}

/// Revalidate and remeasure a candidate against the current filesystem state.
///
/// Callers can explicitly request updated size and age estimates. The TUI
/// reuses its scan measurements for deletion. The candidate keeps its original
/// identity and safety anchor so the final cleanup revalidation still detects
/// replacement or containment changes.
pub fn refresh_candidate(
    candidate: &CacheCandidate,
    protect_days: u64,
) -> Result<CacheCandidate, Error> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    if native::handles(&candidate.kind) {
        return native::refresh(candidate, protect_days, now)
            .map_err(|message| Error::Conflict { message });
    }
    revalidate(candidate).map_err(|message| Error::Conflict { message })?;

    let measurement = measure_tree(&candidate.path);
    let bytes = measurement.bytes;
    let modified_unix = measurement.modified_unix;
    let age_days = modified_unix.map(|modified| now.saturating_sub(modified) / 86_400);

    let mut refreshed = candidate.clone();
    refreshed.bytes = bytes;
    refreshed.allocated_bytes = measurement.allocated_bytes;
    refreshed.modified_unix = modified_unix;
    refreshed.age_days = age_days;
    (refreshed.protected, refreshed.protection_note) =
        protection(&candidate.kind, age_days, protect_days);
    refreshed.tree_fingerprint = measurement.fingerprint;
    Ok(refreshed)
}

#[cfg(unix)]
pub(crate) fn identity(metadata: &fs::Metadata) -> FileIdentity {
    use std::os::unix::fs::MetadataExt;
    FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    }
}

#[cfg(not(unix))]
pub(crate) fn identity(metadata: &fs::Metadata) -> FileIdentity {
    FileIdentity {
        modified_unix: metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs()),
    }
}

pub(crate) fn revalidate(candidate: &CacheCandidate) -> Result<(), String> {
    if native::handles(&candidate.kind) {
        return native::revalidate(candidate);
    }
    let metadata = fs::symlink_metadata(&candidate.path)
        .map_err(|error| format!("cannot stat path: {error}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err("path is no longer a real directory".to_owned());
    }
    if identity(&metadata) != candidate.identity {
        return Err("filesystem identity changed after scanning".to_owned());
    }

    let canonical_path = candidate
        .path
        .canonicalize()
        .map_err(|error| format!("cannot resolve path: {error}"))?;
    let canonical_anchor = candidate
        .anchor
        .canonicalize()
        .map_err(|error| format!("cannot resolve safety anchor: {error}"))?;
    if canonical_path == canonical_anchor || !canonical_path.starts_with(&canonical_anchor) {
        return Err("path escaped its scan root".to_owned());
    }

    match candidate.scope {
        CacheScope::Project => {
            let current = identify_project_cache(&candidate.path)
                .ok_or_else(|| "cache ownership markers disappeared".to_owned())?;
            if current.kind != candidate.kind {
                return Err("cache kind changed after scanning".to_owned());
            }
        }
        CacheScope::Global => {
            let still_known = global_paths()
                .into_iter()
                .any(|known| known.kind == candidate.kind && known.path == candidate.path);
            if !still_known {
                return Err("path is no longer a configured global cache".to_owned());
            }
        }
    }
    Ok(())
}

pub(crate) fn revalidate_for_delete(candidate: &CacheCandidate) -> Result<(), String> {
    if native::handles(&candidate.kind) {
        // The native removal inspects the entry itself immediately before it
        // acts, so a second inspection here would only widen the window.
        return Ok(());
    }
    revalidate(candidate)?;
    if requires_quiescent_tree(&candidate.kind) && temporary_tree_changed(candidate) {
        return Err("temporary storage changed after it was measured; scan again".to_owned());
    }
    Ok(())
}

fn requires_quiescent_tree(kind: &str) -> bool {
    matches!(
        kind,
        "macos-chrome-signing-clones" | "macos-temporary-build-cache" | "macos-temporary-workspace"
    )
}

fn temporary_tree_changed(candidate: &CacheCandidate) -> bool {
    measure_tree(&candidate.path).fingerprint != candidate.tree_fingerprint
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::*;

    #[test]
    fn only_downloaded_sources_lose_their_pins() {
        let temp = tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let store = |name: &str, network_restore| {
            let path = root.join(name);
            fs::create_dir(&path).unwrap();
            GlobalPath {
                path,
                label: None,
                kind: "test",
                ecosystem: "test",
                network_restore,
                cleanable: false,
                minimum_bytes: 0,
            }
        };
        let globals = [store("downloads", true), store("workspace", false)];
        let kept = root.join("workspace/app/rust-toolchain.toml");
        let mut files = vec![root.join("downloads/dep/rust-toolchain.toml"), kept.clone()];

        drop_downloaded(&mut files, &globals);
        assert_eq!(files, [kept]);
    }

    #[test]
    fn discovers_cargo_target_and_skips_git_metadata() {
        let temp = tempdir().unwrap();
        let project = temp.path().join("demo");
        fs::create_dir_all(project.join("target/debug")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();
        fs::write(project.join("target/debug/app"), [0_u8; 32]).unwrap();
        fs::create_dir_all(project.join(".git/target")).unwrap();

        let report = discover(&DiscoveryOptions {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        })
        .unwrap();

        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.candidates[0].kind, "cargo-target");
        assert_eq!(report.candidates[0].bytes, 32);
        assert!(report.candidates[0].allocated_bytes >= 32);
    }

    #[test]
    fn progressive_discovery_reports_recognition_before_measurement() {
        let temp = tempdir().unwrap();
        let project = temp.path().join("demo");
        let target = project.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();
        fs::write(target.join("artifact"), [0_u8; 32]).unwrap();
        let events = Mutex::new(Vec::new());

        let report = discover_with_progress(
            &DiscoveryOptions {
                roots: vec![temp.path().to_path_buf()],
                scope: ScopeFilter::Project,
                kinds: Vec::new(),
                protect_days: 7,
            },
            |event| {
                events.lock().unwrap().push(match event {
                    DiscoveryEvent::Discovered(cache) => {
                        format!("discovered:{}", cache.path.display())
                    }
                    DiscoveryEvent::Measured(cache) => {
                        format!("measured:{}", cache.path.display())
                    }
                    DiscoveryEvent::Skipped { path } => format!("skipped:{}", path.display()),
                    DiscoveryEvent::Warning(warning) => format!("warning:{warning}"),
                });
            },
        )
        .unwrap();

        let events = events.into_inner().unwrap();
        let canonical_target = temp.path().canonicalize().unwrap().join("demo/target");
        assert_eq!(report.candidates.len(), 1);
        assert_eq!(
            events,
            vec![
                format!("discovered:{}", canonical_target.display()),
                format!("measured:{}", canonical_target.display()),
            ]
        );
    }

    #[test]
    fn progressive_discovery_deduplicates_overlapping_roots_before_emitting() {
        let temp = tempdir().unwrap();
        let project = temp.path().join("demo");
        fs::create_dir_all(project.join("target")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();
        let discoveries = Mutex::new(0_usize);

        let options = DiscoveryOptions {
            roots: vec![temp.path().to_path_buf(), project],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        };
        assert_eq!(canonical_project_roots(&options).unwrap().len(), 1);

        let report = discover_with_progress(&options, |event| {
            if matches!(event, DiscoveryEvent::Discovered(_)) {
                *discoveries.lock().unwrap() += 1;
            }
        })
        .unwrap();

        assert_eq!(report.candidates.len(), 1);
        assert_eq!(discoveries.into_inner().unwrap(), 1);
    }

    #[test]
    fn atomic_discovery_also_collapses_overlapping_roots() {
        let temp = tempdir().unwrap();
        let project = temp.path().join("demo");
        fs::create_dir_all(project.join("target")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();

        let report = discover(&DiscoveryOptions {
            roots: vec![temp.path().to_path_buf(), project],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        })
        .unwrap();

        assert_eq!(report.candidates.len(), 1);
    }

    #[test]
    fn remembered_paths_are_measured_before_the_project_crawl() {
        let temp = tempdir().unwrap();
        let first_project = temp.path().join("alpha");
        let first_target = first_project.join("target");
        let priority_project = temp.path().join("zulu");
        let priority_target = priority_project.join("target");
        for (project, target) in [
            (&first_project, &first_target),
            (&priority_project, &priority_target),
        ] {
            fs::create_dir_all(target).unwrap();
            fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();
            fs::write(target.join("artifact"), [0_u8; 32]).unwrap();
        }
        let discoveries = Mutex::new(Vec::new());

        let report = discover_with_progress_prioritized(
            &DiscoveryOptions {
                roots: vec![temp.path().to_path_buf()],
                scope: ScopeFilter::Project,
                kinds: Vec::new(),
                protect_days: 7,
            },
            &[priority_target.clone(), PathBuf::from("/outside/untrusted")],
            |event| {
                if let DiscoveryEvent::Discovered(cache) = event {
                    discoveries.lock().unwrap().push(cache.path);
                }
            },
        )
        .unwrap();

        assert_eq!(report.candidates.len(), 2);
        assert_eq!(
            discoveries.lock().unwrap().first(),
            Some(&priority_target.canonicalize().unwrap())
        );
    }

    /// A crawl that finds more caches than there are workers must never wait
    /// for a measurement that only the waiting worker could run.
    #[test]
    fn a_single_worker_finishes_a_scan_with_many_caches() {
        let temp = tempdir().unwrap();
        for index in 0..8 {
            let project = temp.path().join(format!("project-{index}"));
            fs::create_dir_all(project.join("target")).unwrap();
            fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();
        }
        let root = temp.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(1)
                .build()
                .unwrap();
            let measured = Mutex::new(0_usize);
            let report = pool.install(|| {
                discover_with_progress(&project_options(root), |event| {
                    if matches!(event, DiscoveryEvent::Measured(_)) {
                        *measured.lock().unwrap() += 1;
                    }
                })
            });
            let _ = tx.send((report.unwrap(), measured.into_inner().unwrap()));
        });

        let (report, measured) = rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the scan finishes with one worker");
        assert_eq!(report.candidates.len(), 8);
        assert_eq!(measured, 8);
    }

    fn project_options(root: PathBuf) -> DiscoveryOptions {
        DiscoveryOptions {
            roots: vec![root],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_crawl_skips_links_and_never_enters_a_cache() {
        let temp = tempdir().unwrap();
        let outside = tempdir().unwrap();
        for project in [
            temp.path().join("app"),
            temp.path().join("app/node_modules/dependency"),
            outside.path().join("linked"),
        ] {
            fs::create_dir_all(project.join("node_modules")).unwrap();
            fs::write(project.join("package.json"), "{}").unwrap();
        }
        let tagged = temp.path().join("tagged");
        fs::create_dir_all(tagged.join("__pycache__")).unwrap();
        fs::write(
            tagged.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        let untagged = temp.path().join("untagged");
        fs::create_dir_all(untagged.join("__pycache__")).unwrap();
        fs::write(untagged.join("CACHEDIR.TAG"), "something else\n").unwrap();
        std::os::unix::fs::symlink(outside.path(), temp.path().join("link")).unwrap();

        let report = discover(&project_options(temp.path().to_path_buf())).unwrap();

        let root = temp.path().canonicalize().unwrap();
        let mut found: Vec<PathBuf> = report
            .candidates
            .iter()
            .map(|candidate| candidate.path.strip_prefix(&root).unwrap().to_path_buf())
            .collect();
        found.sort();
        assert_eq!(
            found,
            ["app/node_modules", "tagged", "untagged/__pycache__"].map(PathBuf::from)
        );
        assert_eq!(report.warnings, Vec::<String>::new());
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_directory_is_named_in_a_warning_and_the_rest_is_scanned() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempdir().unwrap();
        let locked = temp.path().join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::create_dir_all(temp.path().join("open/__pycache__")).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let readable_anyway = fs::read_dir(&locked).is_ok();

        let report = discover(&project_options(temp.path().to_path_buf())).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();

        assert_eq!(report.candidates.len(), 1);
        // Root reads the directory whatever its mode says.
        if !readable_anyway {
            assert_eq!(report.warnings.len(), 1);
            assert!(report.warnings[0].contains("locked: Permission denied"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn hard_links_are_counted_once_in_tree_sizes() {
        let temp = tempdir().unwrap();
        let project = temp.path().join("demo");
        fs::create_dir_all(project.join("target")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();
        fs::write(project.join("target/object"), [0_u8; 128]).unwrap();
        fs::hard_link(
            project.join("target/object"),
            project.join("target/object-link"),
        )
        .unwrap();

        let report = discover(&DiscoveryOptions {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 0,
        })
        .unwrap();

        assert_eq!(report.candidates[0].bytes, 128);
    }

    #[test]
    fn refuses_unknown_kind() {
        let error = discover(&DiscoveryOptions {
            roots: Vec::new(),
            scope: ScopeFilter::Global,
            kinds: vec!["imaginary".to_owned()],
            protect_days: 7,
        })
        .unwrap_err();
        assert_eq!(error.kind(), "invalid_input");
    }

    #[test]
    fn refresh_candidate_observes_new_files_and_recent_activity() {
        let temp = tempdir().unwrap();
        let project = temp.path().join("demo");
        let target = project.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();

        let mut report = discover(&DiscoveryOptions {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 0,
        })
        .unwrap();
        report.candidates[0].age_days = Some(30);
        report.candidates[0].bytes = 0;
        fs::write(target.join("new-object"), [7_u8; 128]).unwrap();

        let refreshed = refresh_candidate(&report.candidates[0], 7).unwrap();

        assert_eq!(refreshed.bytes, 128);
        assert_eq!(refreshed.age_days, Some(0));
        assert!(refreshed.protected);
    }

    /// A Cargo project whose target holds a host profile and a cross-compiled
    /// profile, each with an incremental cache, plus an `incremental` directory
    /// that is not inside a profile.
    fn cargo_project_with_incremental(root: &Path) -> PathBuf {
        let project = root.join("demo");
        let target = project.join("target");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();
        for profile in [
            target.join("debug"),
            target.join("aarch64-apple-darwin/release"),
        ] {
            fs::create_dir_all(profile.join(".fingerprint")).unwrap();
            fs::create_dir_all(profile.join("incremental/demo-1")).unwrap();
            fs::write(profile.join(".cargo-lock"), b"").unwrap();
            fs::write(
                profile.join("incremental/demo-1/query-cache.bin"),
                [1_u8; 64],
            )
            .unwrap();
            fs::write(profile.join("dep-artifact"), [2_u8; 16]).unwrap();
        }
        fs::create_dir_all(target.join("doc/incremental")).unwrap();
        fs::write(target.join("doc/incremental/page"), [3_u8; 8]).unwrap();
        target
    }

    #[test]
    fn discovers_incremental_caches_of_every_profile_inside_a_cargo_target() {
        let temp = tempdir().unwrap();
        let target = cargo_project_with_incremental(temp.path());

        let report = discover(&DiscoveryOptions {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        })
        .unwrap();

        let mut found: Vec<(&str, PathBuf)> = report
            .candidates
            .iter()
            .map(|candidate| (candidate.kind.as_str(), candidate.path.clone()))
            .collect();
        found.sort();
        let target = target.canonicalize().unwrap();
        assert_eq!(
            found,
            vec![
                (
                    "cargo-incremental",
                    target.join("aarch64-apple-darwin/release/incremental")
                ),
                ("cargo-incremental", target.join("debug/incremental")),
                ("cargo-target", target.clone()),
            ]
        );
    }

    #[test]
    fn incremental_caches_are_unprotected_while_their_fresh_target_is_protected() {
        let temp = tempdir().unwrap();
        cargo_project_with_incremental(temp.path());

        let report = discover(&DiscoveryOptions {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        })
        .unwrap();

        for candidate in &report.candidates {
            assert_eq!(candidate.age_days, Some(0), "{}", candidate.path.display());
            if candidate.kind == "cargo-incremental" {
                assert!(!candidate.protected);
                assert_eq!(
                    candidate.protection_note.as_deref(),
                    Some(CARGO_INCREMENTAL_NOTE)
                );
                let refreshed = refresh_candidate(candidate, 7).unwrap();
                assert!(!refreshed.protected);
                assert!(refreshed.protection_note.is_some());
            } else {
                assert!(candidate.protected);
                assert_eq!(candidate.protection_note, None);
            }
        }
    }

    #[test]
    fn incremental_caches_are_found_when_only_their_kind_is_requested() {
        let temp = tempdir().unwrap();
        cargo_project_with_incremental(temp.path());
        let options = DiscoveryOptions {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: vec!["cargo-incremental".to_owned()],
            protect_days: 7,
        };

        let atomic = discover(&options).unwrap();
        let progressive = discover_with_progress(&options, |_| {}).unwrap();

        for report in [atomic, progressive] {
            assert_eq!(report.candidates.len(), 2);
            assert!(
                report
                    .candidates
                    .iter()
                    .all(|candidate| candidate.kind == "cargo-incremental")
            );
            assert_eq!(report.total_bytes(), 128);
        }
    }

    #[test]
    fn totals_count_a_cache_inside_another_listed_cache_once() {
        let temp = tempdir().unwrap();
        cargo_project_with_incremental(temp.path());

        let report = discover_with_progress(
            &DiscoveryOptions {
                roots: vec![temp.path().to_path_buf()],
                scope: ScopeFilter::Project,
                kinds: Vec::new(),
                protect_days: 7,
            },
            |_| {},
        )
        .unwrap();

        let target = report
            .candidates
            .iter()
            .find(|candidate| candidate.kind == "cargo-target")
            .unwrap();
        assert_eq!(report.candidates.len(), 3);
        assert_eq!(target.bytes, 64 + 16 + 64 + 16 + 8);
        assert_eq!(report.total_bytes(), target.bytes);
        assert_eq!(report.total_allocated_bytes(), target.allocated_bytes);
    }

    #[test]
    fn an_incremental_directory_outside_a_cargo_profile_is_not_recognized() {
        let temp = tempdir().unwrap();
        let target = cargo_project_with_incremental(temp.path());
        let profile = target.join("debug");

        assert!(identify_project_cache(&target.join("doc/incremental")).is_none());
        fs::remove_file(profile.join(".cargo-lock")).unwrap();
        assert!(identify_project_cache(&profile.join("incremental")).is_none());
        fs::write(profile.join(".cargo-lock"), b"").unwrap();
        fs::remove_file(temp.path().join("demo/Cargo.toml")).unwrap();
        assert!(identify_project_cache(&profile.join("incremental")).is_none());
    }

    #[test]
    fn recognizes_major_ecosystem_project_caches() {
        let temp = tempdir().unwrap();
        let fixtures: &[(&str, &str, &[&str])] = &[
            ("node", "package.json", &["node_modules"]),
            ("gradle", "build.gradle.kts", &["build", ".gradle"]),
            ("maven", "pom.xml", &["target"]),
            ("dotnet", "demo.csproj", &["bin", "obj"]),
            ("php", "composer.json", &["vendor"]),
            ("swift", "Package.swift", &[".build"]),
            ("zig", "build.zig", &[".zig-cache"]),
            ("dart", "pubspec.yaml", &[".dart_tool", "build"]),
            ("elixir", "mix.exs", &["_build", "deps"]),
            ("stack", "stack.yaml", &[".stack-work"]),
            ("terraform", "main.tf", &[".terraform"]),
        ];
        for (project_name, marker, caches) in fixtures {
            let project = temp.path().join(project_name);
            fs::create_dir_all(&project).unwrap();
            fs::write(project.join(marker), "fixture").unwrap();
            for cache in *caches {
                fs::create_dir_all(project.join(cache)).unwrap();
            }
        }

        let python = temp.path().join("python");
        fs::create_dir_all(python.join(".venv")).unwrap();
        fs::write(python.join(".venv/pyvenv.cfg"), "home = /python").unwrap();
        for cache in ["__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache"] {
            fs::create_dir_all(python.join(cache)).unwrap();
        }

        let ruby = temp.path().join("ruby");
        fs::create_dir_all(ruby.join("vendor/bundle")).unwrap();
        fs::write(ruby.join("Gemfile"), "source 'https://example.invalid'").unwrap();

        let cmake = temp.path().join("cmake");
        fs::create_dir_all(cmake.join("build")).unwrap();
        fs::write(cmake.join("build/CMakeCache.txt"), "fixture").unwrap();

        let cabal = temp.path().join("cabal");
        fs::create_dir_all(cabal.join("dist-newstyle")).unwrap();
        fs::write(cabal.join("demo.cabal"), "name: demo").unwrap();

        let renv = temp.path().join("r");
        fs::create_dir_all(renv.join("renv/library")).unwrap();
        fs::write(renv.join("renv.lock"), "{}").unwrap();

        let tagged = temp.path().join("tagged-cache");
        fs::create_dir_all(&tagged).unwrap();
        fs::write(
            tagged.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();

        let report = discover(&DiscoveryOptions {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        })
        .unwrap();
        let kinds: HashSet<&str> = report
            .candidates
            .iter()
            .map(|candidate| candidate.kind.as_str())
            .collect();

        for expected in [
            "node-modules",
            "gradle-build",
            "gradle-project-cache",
            "maven-target",
            "dotnet-bin",
            "dotnet-obj",
            "composer-vendor",
            "swift-build",
            "zig-project-cache",
            "dart-tool",
            "dart-build",
            "mix-build",
            "mix-deps",
            "stack-work",
            "terraform-modules",
            "python-venv",
            "python-bytecode",
            "pytest-cache",
            "mypy-cache",
            "ruff-cache",
            "bundler-vendor",
            "cmake-build",
            "cabal-dist",
            "renv-library",
            "cachedir-tag",
        ] {
            assert!(kinds.contains(expected), "missing {expected}: {kinds:?}");
        }
    }

    #[test]
    fn minimum_size_hides_small_diagnostic_locations() {
        let temp = tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("artifact"), [0_u8; 32]).unwrap();

        let raw = RawCandidate {
            kind: "macos-temporary-workspace".to_owned(),
            ecosystem: "macos".to_owned(),
            scope: CacheScope::Global,
            path: workspace,
            label: None,
            anchor: temp.path().to_path_buf(),
            network_restore: false,
            cleanable: false,
            minimum_bytes: 64,
        };

        assert!(measure_candidate(raw, 7, 0).is_none());
    }

    #[test]
    fn temporary_candidates_must_stay_unchanged_until_deletion() {
        assert!(requires_quiescent_tree("macos-temporary-workspace"));

        let temp = tempdir().unwrap();
        let target = temp.path().join("cache");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("artifact"), [0_u8; 32]).unwrap();
        let metadata = fs::symlink_metadata(&target).unwrap();
        let measurement = measure_tree(&target);
        let candidate = CacheCandidate {
            kind: "macos-temporary-build-cache".to_owned(),
            ecosystem: "macos".to_owned(),
            scope: CacheScope::Global,
            path: target.clone(),
            label: None,
            bytes: measurement.bytes,
            allocated_bytes: measurement.allocated_bytes,
            modified_unix: measurement.modified_unix,
            age_days: Some(0),
            protected: true,
            protection_note: None,
            network_restore: false,
            cleanable: true,
            scan_only_reason: None,
            anchor: temp.path().to_path_buf(),
            pin_files: Arc::default(),
            identity: identity(&metadata),
            tree_fingerprint: measurement.fingerprint,
        };

        assert!(!temporary_tree_changed(&candidate));
        fs::write(target.join("new-artifact"), [0_u8; 64]).unwrap();
        assert!(temporary_tree_changed(&candidate));
    }
}
