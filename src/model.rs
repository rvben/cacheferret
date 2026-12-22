use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// Output selected by the caller or TTY detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Json,
}

/// Where a cache lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheScope {
    Project,
    Global,
}

impl CacheScope {
    /// The name used in text, JSON and `--scope`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Global => "global",
        }
    }
}

/// Scope accepted by discovery commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeFilter {
    All,
    Project,
    Global,
}

impl ScopeFilter {
    pub(crate) fn includes(self, scope: CacheScope) -> bool {
        matches!(self, ScopeFilter::All)
            || matches!((self, scope), (ScopeFilter::Project, CacheScope::Project))
            || matches!((self, scope), (ScopeFilter::Global, CacheScope::Global))
    }
}

/// Common discovery controls.
#[derive(Debug, Clone)]
pub struct DiscoveryOptions {
    pub roots: Vec<PathBuf>,
    pub scope: ScopeFilter,
    pub kinds: Vec<String>,
    pub protect_days: u64,
}

/// A recognized cache that is waiting for its filesystem tree to be measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredCache {
    pub kind: String,
    pub ecosystem: String,
    pub scope: CacheScope,
    pub path: PathBuf,
    pub cleanable: bool,
}

/// Incremental progress emitted while discovery and measurement overlap.
#[derive(Debug, Clone)]
pub enum DiscoveryEvent {
    Discovered(DiscoveredCache),
    Measured(Box<CacheCandidate>),
    Skipped { path: PathBuf },
    Warning(String),
}

/// A discovered cache directory.
#[derive(Debug, Clone, Serialize)]
pub struct CacheCandidate {
    pub kind: String,
    pub ecosystem: String,
    pub scope: CacheScope,
    pub path: PathBuf,
    /// Human-readable name for entries whose path alone does not identify
    /// them, such as a simulator device or runtime.
    pub label: Option<String>,
    pub bytes: u64,
    /// Filesystem blocks attributed to this tree. Shared clone blocks may make
    /// this larger than the space a deletion can actually reclaim.
    pub allocated_bytes: u64,
    /// The allocated blocks that nothing outside this tree shares through
    /// clones, snapshots or hard links, so deleting it frees at least these.
    /// `None` when the filesystem or the owning tool does not tell.
    pub exclusive_bytes: Option<u64>,
    pub modified_unix: Option<u64>,
    pub age_days: Option<u64>,
    pub protected: bool,
    /// Why the entry is unprotected although its age alone would protect it,
    /// such as a cache the next build recreates or a superseded runtime.
    pub protection_note: Option<String>,
    pub network_restore: bool,
    pub cleanable: bool,
    /// Why this entry is scan-only although its kind can be cleaned, such as a
    /// toolchain that a project pins.
    pub scan_only_reason: Option<String>,
    #[serde(skip)]
    pub(crate) anchor: PathBuf,
    /// Toolchain pin files known when the entry was scanned. They are read
    /// again before a toolchain is removed.
    #[serde(skip)]
    pub(crate) pin_files: Arc<[PathBuf]>,
    #[serde(skip)]
    pub(crate) identity: FileIdentity,
    #[serde(skip)]
    pub(crate) tree_fingerprint: TreeFingerprint,
}

impl CacheCandidate {
    /// The label when one exists, otherwise the path.
    pub fn display_name(&self) -> String {
        self.label
            .clone()
            .unwrap_or_else(|| self.path.display().to_string())
    }

    /// Whether routine cleaning leaves the cache alone because it was used in
    /// the last `protect_days` days, or because its age is unknown.
    fn is_protected_for(&self, protect_days: u64) -> bool {
        self.protection_note.is_none() && self.age_days.is_none_or(|days| days < protect_days)
    }
}

/// Filesystem identity captured during discovery and checked again before removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    #[cfg(unix)]
    pub device: u64,
    #[cfg(unix)]
    pub inode: u64,
    #[cfg(not(unix))]
    pub modified_unix: Option<u64>,
}

/// Volatile-tree state captured during measurement and checked before cleanup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TreeFingerprint {
    pub bytes: u64,
    pub allocated_bytes: u64,
    pub entries: u64,
    pub latest_modified_nanos: Option<u128>,
}

/// Complete scan result before output pagination.
#[derive(Debug, Clone)]
pub struct ScanReport {
    pub candidates: Vec<CacheCandidate>,
    pub warnings: Vec<String>,
}

/// Storage managed by a native tool rather than a filesystem path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NativeResource {
    pub provider: String,
    pub scope: String,
    pub kind: String,
    pub label: String,
    pub total_count: u64,
    pub active_count: u64,
    pub bytes: u64,
    pub reclaimable_bytes: u64,
    pub cleanable: bool,
}

/// A bounded, actionable problem reported by a native storage provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NativeDiagnostic {
    pub provider: String,
    pub kind: String,
    pub message: String,
    pub retryable: bool,
}

/// Complete read-only inspection result for a native storage provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NativeReport {
    pub provider: String,
    pub available: bool,
    pub resources: Vec<NativeResource>,
    pub diagnostics: Vec<NativeDiagnostic>,
}

/// A tagged Docker image that no container, running or stopped, was created from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DockerImage {
    /// `repository:tag`, the name the image is removed by.
    pub reference: String,
    pub id: String,
    /// Logical size, including layers shared with other images.
    pub bytes: u64,
    /// Size of the layers no other image shares.
    pub unique_bytes: u64,
    /// Docker's relative creation time, such as `5 days ago`, when reported.
    pub created: Option<String>,
}

/// An image that was confirmed for removal but kept, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkippedImage {
    pub reference: String,
    pub reason: String,
}

/// The unused tagged images found by a fresh Docker inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnusedDockerImages {
    /// The `Images` storage class as `docker system df` reports it.
    pub resource: NativeResource,
    pub images: Vec<DockerImage>,
    pub diagnostics: Vec<NativeDiagnostic>,
}

impl UnusedDockerImages {
    /// Space the removal frees at least: the unshared layers of each listed
    /// image, counted once per image ID however many tags point at it.
    pub fn unique_bytes(&self) -> u64 {
        unique_image_bytes(&self.images)
    }
}

/// Unshared bytes of `images`, counting each image ID once.
pub fn unique_image_bytes(images: &[DockerImage]) -> u64 {
    let mut seen = HashSet::new();
    images
        .iter()
        .filter(|image| seen.insert(image.id.as_str()))
        .fold(0, |total, image| total.saturating_add(image.unique_bytes))
}

/// Result of a Docker-owned build-cache or unused-image preview or cleanup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NativeCleanReport {
    pub provider: String,
    pub kind: String,
    pub changed: bool,
    pub dry_run: bool,
    pub confirmed: bool,
    pub before: NativeResource,
    pub after: Option<NativeResource>,
    pub reported_reclaimed_bytes: Option<u64>,
    pub estimated_removed_bytes: u64,
    /// Host-side space return performed after the prune, when the Docker
    /// daemon runs inside a VM that does not release freed blocks by itself.
    pub trim: Option<NativeTrim>,
    /// Unused tagged images the operation covers; empty for the build cache.
    pub images: Vec<DockerImage>,
    /// References of the images that were removed.
    pub removed_images: Vec<String>,
    /// Confirmed images that were kept, with the reason.
    pub skipped_images: Vec<SkippedImage>,
    pub diagnostics: Vec<NativeDiagnostic>,
}

/// A filesystem trim run in a VM so prune-freed blocks can be released to the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NativeTrim {
    pub method: String,
    pub profile: String,
    /// Bytes `fstrim -v` reports as submitted for discard. This can include
    /// extents discarded earlier, so it is not the space the host regained.
    pub trim_reported_bytes: Option<u64>,
}

impl NativeCleanReport {
    pub fn preview(before: NativeResource, dry_run: bool, confirmed: bool) -> Self {
        Self {
            provider: before.provider.clone(),
            kind: before.kind.clone(),
            changed: false,
            dry_run,
            confirmed,
            before,
            after: None,
            reported_reclaimed_bytes: None,
            estimated_removed_bytes: 0,
            trim: None,
            images: Vec::new(),
            removed_images: Vec::new(),
            skipped_images: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    /// A preview of removing the unused tagged images, which changes nothing.
    pub fn images_preview(unused: UnusedDockerImages, dry_run: bool, confirmed: bool) -> Self {
        Self {
            images: unused.images,
            diagnostics: unused.diagnostics,
            ..Self::preview(unused.resource, dry_run, confirmed)
        }
    }
}

impl NativeReport {
    pub fn total_bytes(&self) -> u64 {
        self.resources
            .iter()
            .fold(0, |total, resource| total.saturating_add(resource.bytes))
    }

    pub fn total_reclaimable_bytes(&self) -> u64 {
        self.resources.iter().fold(0, |total, resource| {
            total.saturating_add(resource.reclaimable_bytes)
        })
    }
}

impl ScanReport {
    /// Apparent size of every listed cache, counting a cache that lies inside
    /// another listed one only once.
    pub fn total_bytes(&self) -> u64 {
        outermost(&self.candidates)
            .into_iter()
            .map(|candidate| candidate.bytes)
            .sum()
    }

    /// Allocated size of every listed cache, counting a cache that lies inside
    /// another listed one only once.
    pub fn total_allocated_bytes(&self) -> u64 {
        outermost(&self.candidates)
            .into_iter()
            .map(|candidate| candidate.allocated_bytes)
            .sum()
    }

    /// Exclusive size of every listed cache, scan-only ones included, counting
    /// a cache that lies inside another listed one only once.
    pub fn total_exclusive(&self) -> ExclusiveBytes {
        exclusive_bytes(outermost(&self.candidates))
    }

    /// Exclusive size of the listed caches that can be deleted, or `None` when
    /// there are none.
    pub fn deletable_exclusive(&self) -> Option<ExclusiveBytes> {
        let deletable = outermost(self.candidates.iter().filter(|cache| cache.cleanable));
        (!deletable.is_empty()).then(|| exclusive_bytes(deletable))
    }
}

/// Sum of the exclusive sizes of a set of caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExclusiveBytes {
    /// `None` when caches were given but none of them has a known size.
    pub bytes: Option<u64>,
    /// How many caches the sum leaves out because their size is unknown.
    pub unknown: usize,
}

impl ExclusiveBytes {
    /// What a deletion is sure to free, when anything is known about it.
    pub fn describe(&self) -> Option<String> {
        self.bytes
            .map(|bytes| format!("frees at least {}", crate::format_minimum_bytes(bytes)))
    }
}

/// Add up what only these caches occupy. None of them may lie inside another.
pub fn exclusive_bytes<'a>(
    candidates: impl IntoIterator<Item = &'a CacheCandidate>,
) -> ExclusiveBytes {
    let mut known = 0;
    let mut unknown = 0;
    let mut bytes = 0_u64;
    for candidate in candidates {
        if let Some(exclusive) = candidate.exclusive_bytes {
            known += 1;
            bytes = bytes.saturating_add(exclusive);
        } else {
            unknown += 1;
        }
    }
    ExclusiveBytes {
        bytes: (known > 0 || unknown == 0).then_some(bytes),
        unknown,
    }
}

/// Apparent size of a set of caches, split by what routine cleaning does with
/// them. The three parts add up to the size of the outermost caches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Breakdown {
    pub cleanable_bytes: u64,
    /// Cleanable, but used recently or of unknown age.
    pub protected_bytes: u64,
    pub scan_only_bytes: u64,
}

impl Breakdown {
    pub fn total_bytes(&self) -> u64 {
        self.cleanable_bytes
            .saturating_add(self.protected_bytes)
            .saturating_add(self.scan_only_bytes)
    }

    fn part(&mut self, class: CleaningClass) -> &mut u64 {
        match class {
            CleaningClass::Cleanable => &mut self.cleanable_bytes,
            CleaningClass::Protected => &mut self.protected_bytes,
            CleaningClass::ScanOnly => &mut self.scan_only_bytes,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CleaningClass {
    Cleanable,
    Protected,
    ScanOnly,
}

/// Split the size of `candidates` into what can be cleaned now, what age
/// protects for `protect_days`, and what is scan-only.
///
/// A cache inside another listed cache is part of the outer one's size. It
/// goes when a cleanable outer cache goes; when only the inner one can be
/// cleaned, its size moves from the outer cache's part to the cleanable part.
pub fn breakdown<'a, I>(candidates: I, protect_days: u64) -> Breakdown
where
    I: IntoIterator<Item = &'a CacheCandidate>,
{
    let mut candidates: Vec<&CacheCandidate> = candidates.into_iter().collect();
    // An outer path is a prefix of the inner one, so it sorts first.
    candidates.sort_by(|left, right| left.path.cmp(&right.path));
    let mut result = Breakdown::default();
    // Each listed path's class, and what is left of the outermost cache it
    // belongs to.
    let mut placed: HashMap<&Path, (CleaningClass, usize)> = HashMap::new();
    let mut remaining: Vec<u64> = Vec::new();
    for candidate in candidates {
        let class = if !candidate.cleanable {
            CleaningClass::ScanOnly
        } else if candidate.is_protected_for(protect_days) {
            CleaningClass::Protected
        } else {
            CleaningClass::Cleanable
        };
        let outer = candidate
            .path
            .ancestors()
            .skip(1)
            .find_map(|ancestor| placed.get(ancestor).copied());
        let place = match outer {
            None => {
                *result.part(class) += candidate.bytes;
                remaining.push(candidate.bytes);
                (class, remaining.len() - 1)
            }
            Some((outer_class, outermost))
                if class == CleaningClass::Cleanable && outer_class != class =>
            {
                let moved = candidate.bytes.min(remaining[outermost]);
                remaining[outermost] -= moved;
                *result.part(outer_class) -= moved;
                result.cleanable_bytes += moved;
                (class, outermost)
            }
            Some(outer) => outer,
        };
        placed.insert(&candidate.path, place);
    }
    result
}

/// The candidates that do not lie inside another of the given candidates.
///
/// A cache can contain another listed cache, such as Cargo's incremental
/// directory inside `target/`. Removing the outer one removes the inner one
/// too, so sums and cleanup batches use only the outermost entries.
pub fn outermost<'a, I>(candidates: I) -> Vec<&'a CacheCandidate>
where
    I: IntoIterator<Item = &'a CacheCandidate>,
{
    let candidates: Vec<&CacheCandidate> = candidates.into_iter().collect();
    let paths: HashSet<&Path> = candidates
        .iter()
        .map(|candidate| candidate.path.as_path())
        .collect();
    candidates
        .into_iter()
        .filter(|candidate| {
            !candidate
                .path
                .ancestors()
                .skip(1)
                .any(|ancestor| paths.contains(ancestor))
        })
        .collect()
}

/// One supported cache kind shown by `catalog`.
#[derive(Debug, Clone, Serialize)]
pub struct CatalogEntry {
    pub kind: &'static str,
    pub ecosystem: &'static str,
    pub scope: CacheScope,
    pub description: &'static str,
    pub network_restore: bool,
    pub cleanable: bool,
}

/// Result of an attempted clean batch.
#[derive(Debug, Clone, Serialize)]
pub struct CleanReport {
    pub changed: bool,
    pub dry_run: bool,
    pub confirmed: bool,
    pub selected: usize,
    pub cleaned: usize,
    pub skipped: usize,
    pub protected_skipped: usize,
    pub policy_skipped: usize,
    pub network_restore_selected: usize,
    /// Legacy alias for `apparent_bytes_selected`.
    pub bytes_selected: u64,
    pub apparent_bytes_selected: u64,
    pub allocated_bytes_selected: u64,
    /// What removing the selected caches frees at the least, leaving out those
    /// of unknown exclusive size. `None` when that is unknown for all of them.
    pub exclusive_bytes_selected: Option<u64>,
    /// Legacy alias for `apparent_bytes_removed`.
    pub bytes_reclaimed_estimate: u64,
    pub apparent_bytes_removed: u64,
    pub allocated_bytes_removed_estimate: u64,
    /// Free-space changes observed around deletion, kept per filesystem to
    /// avoid double-counting storage pools shared by multiple volumes.
    pub filesystem_deltas: Vec<FilesystemSpaceDelta>,
    pub selected_targets: Vec<CleanTarget>,
    pub cleaned_paths: Vec<PathBuf>,
    /// Cleaned paths whose removal the owning tool accepted but has not
    /// finished; their size is not counted in the removed-bytes estimates.
    pub deferred_paths: Vec<PathBuf>,
    pub skipped_paths: Vec<SkippedPath>,
}

/// A compact, reviewable description of a cleanup target.
#[derive(Debug, Clone, Serialize)]
pub struct CleanTarget {
    pub kind: String,
    pub path: PathBuf,
    pub label: Option<String>,
    pub bytes: u64,
    pub allocated_bytes: u64,
    pub exclusive_bytes: Option<u64>,
    pub network_restore: bool,
}

impl From<&CacheCandidate> for CleanTarget {
    fn from(candidate: &CacheCandidate) -> Self {
        Self {
            kind: candidate.kind.clone(),
            path: candidate.path.clone(),
            label: candidate.label.clone(),
            bytes: candidate.bytes,
            allocated_bytes: candidate.allocated_bytes,
            exclusive_bytes: candidate.exclusive_bytes,
            network_restore: candidate.network_restore,
        }
    }
}

/// An observed before/after free-space measurement for one filesystem.
#[derive(Debug, Clone, Serialize)]
pub struct FilesystemSpaceDelta {
    pub probe_path: PathBuf,
    pub free_bytes_before: u64,
    pub free_bytes_after: u64,
    pub delta_bytes: i64,
}

impl CleanReport {
    /// Return a directly observable net change when cleanup touched exactly one
    /// measured filesystem. Multiple deltas are intentionally not summed:
    /// APFS volumes can share the same underlying storage pool.
    pub fn observed_free_bytes_delta(&self) -> Option<i64> {
        (self.filesystem_deltas.len() == 1).then(|| self.filesystem_deltas[0].delta_bytes)
    }
}

/// Candidate refused during final validation or deletion.
#[derive(Debug, Clone, Serialize)]
pub struct SkippedPath {
    pub path: PathBuf,
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache(path: &str, bytes: u64, age_days: Option<u64>, cleanable: bool) -> CacheCandidate {
        CacheCandidate {
            kind: "cargo-target".to_owned(),
            ecosystem: "rust".to_owned(),
            scope: CacheScope::Project,
            path: PathBuf::from(path),
            label: None,
            bytes,
            allocated_bytes: bytes,
            exclusive_bytes: Some(bytes),
            modified_unix: None,
            age_days,
            protected: false,
            protection_note: None,
            network_restore: false,
            cleanable,
            scan_only_reason: None,
            anchor: PathBuf::from("/"),
            pin_files: Arc::default(),
            identity: FileIdentity {
                #[cfg(unix)]
                device: 0,
                #[cfg(unix)]
                inode: 0,
                #[cfg(not(unix))]
                modified_unix: None,
            },
            tree_fingerprint: TreeFingerprint {
                bytes,
                allocated_bytes: bytes,
                entries: 0,
                latest_modified_nanos: None,
            },
        }
    }

    fn split(candidates: Vec<CacheCandidate>) -> (u64, u64, u64) {
        let parts = breakdown(&candidates, 7);
        let report = ScanReport {
            candidates,
            warnings: Vec::new(),
        };
        assert_eq!(parts.total_bytes(), report.total_bytes());
        (
            parts.cleanable_bytes,
            parts.protected_bytes,
            parts.scan_only_bytes,
        )
    }

    #[test]
    fn an_unknown_exclusive_size_is_counted_and_never_taken_for_zero() {
        let known = cache("/a", 5, None, true);
        let unknown = CacheCandidate {
            exclusive_bytes: None,
            ..cache("/b", 7, None, true)
        };
        let sum = |candidates: &[&CacheCandidate]| {
            let sum = exclusive_bytes(candidates.iter().copied());
            (sum.bytes, sum.unknown)
        };

        assert_eq!(sum(&[]), (Some(0), 0));
        assert_eq!(sum(&[&known, &unknown, &known]), (Some(10), 1));
        assert_eq!(sum(&[&unknown]), (None, 1));
        assert_eq!(exclusive_bytes([&unknown]).describe(), None);
        assert_eq!(
            exclusive_bytes([&known]).describe().as_deref(),
            Some("frees at least 5 B")
        );
        let almost_two = cache("/c", 2 * 1024 * 1024 - 1, None, true);
        assert_eq!(
            exclusive_bytes([&almost_two]).describe().as_deref(),
            Some("frees at least 1.9 MiB")
        );
    }

    #[test]
    fn a_breakdown_separates_old_recent_and_scan_only_caches() {
        assert_eq!(
            split(vec![
                cache("/a", 1, Some(7), true),
                cache("/b", 10, Some(6), true),
                cache("/c", 100, None, true),
                cache("/d", 1000, Some(400), false),
            ]),
            (1, 110, 1000)
        );
    }

    #[test]
    fn a_breakdown_counts_a_nested_cache_where_cleaning_would_take_it() {
        let mut incremental = cache("/p/target/debug/incremental", 30, Some(0), true);
        incremental.protection_note = Some("the next build recreates it".to_owned());

        assert_eq!(
            split(vec![
                incremental.clone(),
                cache("/p/target", 100, Some(0), true)
            ]),
            (30, 70, 0),
            "a cleanable cache inside a protected one can be cleaned by itself"
        );
        assert_eq!(
            split(vec![
                cache("/p/target", 100, Some(30), true),
                incremental.clone(),
                cache("/p/target/debug", 40, Some(0), true),
            ]),
            (100, 0, 0),
            "everything inside a cleanable cache goes with it"
        );
        assert_eq!(
            split(vec![
                cache("/p/target", 100, Some(0), false),
                cache("/p/target/debug", 40, Some(0), true),
                incremental,
            ]),
            (30, 0, 70)
        );
        assert_eq!(
            split(vec![
                cache("/p", 20, Some(0), true),
                cache("/p/a", 15, Some(30), true),
                cache("/p/b", 15, Some(30), true),
            ]),
            (20, 0, 0),
            "sizes that changed between measurements never go below zero"
        );
    }
}
