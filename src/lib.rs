//! CacheFerret finds and safely removes rebuildable developer caches.

#![recursion_limit = "256"]

mod catalog;
mod cleaner;
mod colima;
mod docker;
mod error;
#[cfg(any(target_os = "macos", test))]
mod macos;
mod measure;
mod model;
mod native;
mod process;
mod rustup;
mod scanner;
pub mod schema;
mod simulator;

pub use catalog::{catalog, default_roots};
pub use cleaner::clean_candidates;
pub use docker::{
    inspect_docker, preview_docker_build_cache, preview_unused_docker_images,
    prune_docker_build_cache, remove_unused_docker_images,
};
pub use error::Error;
pub use model::{
    Breakdown, CacheCandidate, CacheScope, CatalogEntry, CleanReport, CleanTarget, DiscoveredCache,
    DiscoveryEvent, DiscoveryOptions, DockerImage, ExclusiveBytes, FilesystemSpaceDelta,
    NativeCleanReport, NativeDiagnostic, NativeReport, NativeResource, NativeTrim, OutputFormat,
    ScanReport, ScopeFilter, SkippedImage, UnusedDockerImages, breakdown, exclusive_bytes,
    outermost, unique_image_bytes,
};
pub use scanner::{
    discover, discover_with_progress, discover_with_progress_prioritized, refresh_candidate,
};

/// Render a byte count compactly for terminal output.
pub fn format_bytes(bytes: u64) -> String {
    format_scaled(bytes, |value| value)
}

/// Render a guaranteed minimum, which rounding must not raise.
pub fn format_minimum_bytes(bytes: u64) -> String {
    format_scaled(bytes, |value| (value * 10.0).floor() / 10.0)
}

fn format_scaled(bytes: u64, round: impl Fn(f64) -> f64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{:.1} {}", round(value), UNITS[unit])
    }
}

/// Render a count with its noun, such as `1 cache` or `3 caches`.
pub fn format_count(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

/// Render a signed byte delta, including an explicit sign for positive values.
pub fn format_signed_bytes(bytes: i64) -> String {
    if bytes >= 0 {
        format!("+{}", format_bytes(bytes as u64))
    } else {
        format!("-{}", format_bytes(bytes.unsigned_abs()))
    }
}
