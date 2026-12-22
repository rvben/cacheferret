//! The clispec.dev v0.3 contract emitted by `cacheferret schema`.

use serde_json::{Value, json};

pub const CLISPEC_VERSION: &str = "0.3";

pub fn contract() -> Value {
    json!({
        "clispec": CLISPEC_VERSION,
        "name": env!("CARGO_PKG_NAME"),
        "version": env!("CARGO_PKG_VERSION"),
        "description": env!("CARGO_PKG_DESCRIPTION"),
        "output": {"tty": "text", "piped": "json"},
        "global_args": [
            {
                "name": "--output",
                "short": "-o",
                "type": "string",
                "enum": ["auto", "json", "text"],
                "default": "auto",
                "description": "Output format. auto = text on a TTY, JSON when piped."
            }
        ],
        "commands": [
            {
                "name": "tui",
                "description": "Browse caches and press d to delete the focused entry.",
                "effects": "idempotent",
                "mutating": true,
                "args": tui_args(),
                "output_kind": "opaque",
                "media_type": "application/x-terminal",
                "errors": ["invalid_input", "io"],
                "stability": "stable",
                "example": {"args": ["tui", "--root", ".", "--scope", "project"]}
            },
            {
                "name": "scan",
                "description": "Find and size developer caches without changing anything. The JSON envelope splits total_bytes into cleanable_bytes, protected_bytes (recent or of unknown age) and scan_only_bytes. total_exclusive_bytes adds up exclusive_bytes over every item, scan-only ones included, leaving out the exclusive_unknown items for which it is not known (null when it is known for none). Totals and exclusive_unknown count an item that lies inside another listed one as part of that one; warnings lists what could not be checked. Also runs when no command is given outside an interactive terminal.",
                "effects": "read_only",
                "mutating": false,
                "cardinality": "unbounded",
                "pagination": {
                    "style": "offset",
                    "offset_arg": "--offset",
                    "limit_arg": "--limit"
                },
                "fields_arg": "--fields",
                "args": discovery_args("all", true),
                "output_fields": candidate_fields(),
                "errors": ["invalid_input", "io"],
                "stability": "stable",
                "example": {"args": ["scan", "--scope", "project", "--root", ".", "--limit", "10"]}
            },
            {
                "name": "docker",
                "description": "Inspect Docker-managed storage without changing daemon state. Build-cache and unused-image cleanup are available as docker clean.",
                "effects": "read_only",
                "mutating": false,
                "cardinality": "unbounded",
                "pagination": {
                    "style": "offset",
                    "offset_arg": "--offset",
                    "limit_arg": "--limit"
                },
                "fields_arg": "--fields",
                "args": native_inspection_args(),
                "output_fields": native_resource_fields(),
                "errors": ["invalid_input"],
                "stability": "stable",
                "example": {"args": ["docker", "--fields", "kind,reclaimable_bytes"]}
            },
            {
                "name": "docker clean",
                "description": "Prune ordinary Docker build cache after a fresh preview and confirmation, or with --unused-images remove the tagged images no container (running or stopped) uses. Image removal runs docker image rm per reference without force, and keeps an image that changed or gained a container since the preview. Never removes containers, volumes, untagged images, or internal/frontend cache records selected by --all.",
                "effects": "idempotent",
                "mutating": true,
                "cardinality": "single",
                "confirmation_bypass_arg": "--yes",
                "fields_arg": "--fields",
                "args": native_clean_args(),
                "output_fields": native_clean_fields(),
                "errors": ["invalid_input", "confirmation_required", "native_unavailable", "native_protocol"],
                "stability": "stable",
                "example": {"args": ["docker", "clean", "--dry-run"]}
            },
            {
                "name": "clean",
                "description": "Remove eligible caches after final validation and explicit confirmation.",
                "effects": "idempotent",
                "mutating": true,
                "cardinality": "single",
                "confirmation_bypass_arg": "--yes",
                "fields_arg": "--fields",
                "args": clean_args(),
                "output_fields": [
                    {"name": "changed", "type": "boolean"},
                    {"name": "dry_run", "type": "boolean"},
                    {"name": "confirmed", "type": "boolean"},
                    {"name": "selected", "type": "integer"},
                    {"name": "cleaned", "type": "integer"},
                    {"name": "skipped", "type": "integer"},
                    {"name": "protected_skipped", "type": "integer"},
                    {"name": "policy_skipped", "type": "integer"},
                    {"name": "network_restore_selected", "type": "integer"},
                    {"name": "bytes_selected", "type": "integer"},
                    {"name": "apparent_bytes_selected", "type": "integer"},
                    {"name": "allocated_bytes_selected", "type": "integer"},
                    {"name": "exclusive_bytes_selected", "type": "integer", "nullable": true, "description": "What removing the selection frees at the least. Leaves out targets of unknown exclusive size, and is null when it is unknown for all of them."},
                    {"name": "bytes_reclaimed_estimate", "type": "integer"},
                    {"name": "apparent_bytes_removed", "type": "integer"},
                    {"name": "allocated_bytes_removed_estimate", "type": "integer"},
                    {
                        "name": "filesystem_deltas",
                        "type": "array",
                        "items": {
                            "type": "object",
                            "fields": [
                                {"name": "probe_path", "type": "string"},
                                {"name": "free_bytes_before", "type": "integer"},
                                {"name": "free_bytes_after", "type": "integer"},
                                {"name": "delta_bytes", "type": "integer"}
                            ]
                        }
                    },
                    {
                        "name": "selected_targets",
                        "type": "array",
                        "items": {
                            "type": "object",
                            "fields": [
                                {"name": "kind", "type": "string"},
                                {"name": "path", "type": "string"},
                                {"name": "label", "type": "string", "nullable": true},
                                {"name": "bytes", "type": "integer"},
                                {"name": "allocated_bytes", "type": "integer"},
                                {"name": "exclusive_bytes", "type": "integer", "nullable": true},
                                {"name": "network_restore", "type": "boolean"}
                            ]
                        }
                    },
                    {"name": "cleaned_paths", "type": "array", "items": {"type": "string"}},
                    {"name": "deferred_paths", "type": "array", "items": {"type": "string"}},
                    {
                        "name": "skipped_paths",
                        "type": "array",
                        "items": {
                            "type": "object",
                            "fields": [
                                {"name": "path", "type": "string"},
                                {"name": "reason", "type": "string"}
                            ]
                        }
                    }
                ],
                "errors": ["invalid_input", "confirmation_required", "conflict", "io"],
                "stability": "stable",
                "example": {"args": ["clean", "--root", ".", "--dry-run"]}
            },
            {
                "name": "catalog",
                "description": "List the closed safety catalog of supported cache kinds.",
                "effects": "read_only",
                "mutating": false,
                "cardinality": "unbounded",
                "pagination": {
                    "style": "offset",
                    "offset_arg": "--offset",
                    "limit_arg": "--limit"
                },
                "fields_arg": "--fields",
                "args": catalog_args(),
                "output_fields": [
                    {"name": "kind", "type": "string"},
                    {"name": "ecosystem", "type": "string"},
                    {"name": "scope", "type": "string", "enum": ["project", "global"]},
                    {"name": "description", "type": "string"},
                    {"name": "network_restore", "type": "boolean"},
                    {"name": "cleanable", "type": "boolean"}
                ],
                "stability": "stable",
                "example": {"args": ["catalog"]}
            },
            {
                "name": "schema",
                "description": "Print this clispec.dev v0.3 contract as JSON.",
                "effects": "read_only",
                "mutating": false,
                "cardinality": "single",
                "args": [
                    {"name": "path", "type": "string[]", "required": false, "description": "Optional command path used to narrow the contract."}
                ],
                "stdout_schema": {"$ref": "https://clispec.dev/schema/v0.3.json"},
                "stability": "stable"
            },
            {
                "name": "completions",
                "description": "Generate a shell completion script.",
                "effects": "read_only",
                "mutating": false,
                "output_kind": "opaque",
                "media_type": "text/x-shellscript",
                "args": [
                    {"name": "shell", "type": "string", "required": true, "enum": ["bash", "zsh", "fish", "powershell", "elvish"], "description": "Target shell."}
                ],
                "stability": "stable"
            }
        ],
        "errors": [
            {"kind": "invalid_input", "exit_code": 2, "retryable": false, "description": "A path, kind, field, or value was invalid."},
            {"kind": "usage", "exit_code": 3, "retryable": false, "description": "The command-line invocation was invalid."},
            {"kind": "io", "exit_code": 4, "retryable": false, "description": "A local filesystem or process operation failed."},
            {"kind": "conflict", "exit_code": 5, "retryable": false, "description": "Every selected target changed or became unsafe before deletion."},
            {"kind": "confirmation_required", "exit_code": 6, "retryable": false, "description": "Cleanup reached a confirmation gate without a TTY."},
            {"kind": "native_unavailable", "exit_code": 7, "retryable": true, "description": "A native provider executable, service, or operation was unavailable."},
            {"kind": "native_protocol", "exit_code": 8, "retryable": false, "description": "A native provider returned data CacheFerret could not safely interpret."}
        ],
        "extensions": {
            "homepage": env!("CARGO_PKG_REPOSITORY"),
            "safety": {
                "follows_symlinks": false,
                "default_protect_days": 7,
                "default_clean_scope": "project"
            }
        }
    })
}

pub fn contract_for(path: &[String]) -> Value {
    let mut value = contract();
    if path.is_empty() {
        return value;
    }
    let query = path.join(" ");
    let prefix = format!("{query} ");
    if let Some(commands) = value.get_mut("commands").and_then(Value::as_array_mut) {
        commands.retain(|command| {
            command
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name == query || name.starts_with(&prefix))
        });
    }
    value
}

pub fn contract_json(path: &[String]) -> String {
    serde_json::to_string_pretty(&contract_for(path)).expect("contract serializes")
}

fn discovery_args(default_scope: &str, paging: bool) -> Vec<Value> {
    let mut args = vec![
        json!({"name": "--root", "type": "path[]", "required": false, "description": "Project directory to scan. Repeat for multiple roots; defaults to common source directories."}),
        json!({"name": "--scope", "type": "string", "enum": ["all", "project", "global"], "default": default_scope, "description": "Project caches, global caches, and recognized temporary-storage locations to include."}),
        json!({"name": "--kind", "type": "string[]", "required": false, "description": "Restrict to kinds returned by `cacheferret catalog`."}),
        json!({"name": "--protect-days", "type": "integer", "default": 7, "description": "Consider caches modified within this many days protected."}),
    ];
    if paging {
        args.extend([
            json!({"name": "--limit", "type": "integer", "default": 100, "description": "Maximum records in this page (1-1000)."}),
            json!({"name": "--offset", "type": "integer", "default": 0, "description": "Zero-based record offset."}),
            json!({"name": "--fields", "type": "string[]", "required": false, "description": "Candidate fields to include."}),
        ]);
    }
    args
}

fn tui_args() -> Vec<Value> {
    let mut args = discovery_args("all", false);
    args.retain(|arg| arg["name"] != "--protect-days");
    args
}

fn clean_args() -> Vec<Value> {
    let mut args = discovery_args("project", false);
    args.extend([
        json!({"name": "--include-recent", "type": "boolean", "default": false, "description": "Include recently modified caches protected by default."}),
        json!({"name": "--dry-run", "type": "boolean", "default": false, "description": "Report what would be removed without changing the filesystem."}),
        json!({"name": "--yes", "short": "-y", "type": "boolean", "default": false, "description": "Confirm cleanup non-interactively."}),
        json!({"name": "--fields", "type": "string[]", "required": false, "description": "Report fields to include in structured output."}),
    ]);
    args
}

fn catalog_args() -> Vec<Value> {
    vec![
        json!({"name": "--limit", "type": "integer", "default": 100, "description": "Maximum records in this page (1-1000)."}),
        json!({"name": "--offset", "type": "integer", "default": 0, "description": "Zero-based record offset."}),
        json!({"name": "--fields", "type": "string[]", "required": false, "description": "Catalog fields to include."}),
    ]
}

fn native_inspection_args() -> Vec<Value> {
    vec![
        json!({"name": "--limit", "type": "integer", "default": 100, "description": "Maximum records in this page (1-1000)."}),
        json!({"name": "--offset", "type": "integer", "default": 0, "description": "Zero-based record offset."}),
        json!({"name": "--fields", "type": "string[]", "required": false, "description": "Native resource fields to include."}),
    ]
}

fn native_clean_args() -> Vec<Value> {
    vec![
        json!({"name": "--unused-images", "type": "boolean", "default": false, "description": "Remove tagged images that no container, running or stopped, uses instead of pruning the build cache. They must be downloaded or rebuilt again before use."}),
        json!({"name": "--dry-run", "type": "boolean", "default": false, "description": "Freshly inspect and report the cleanup without changing Docker state."}),
        json!({"name": "--yes", "short": "-y", "type": "boolean", "default": false, "description": "Confirm the cleanup non-interactively."}),
        json!({"name": "--fields", "type": "string[]", "required": false, "description": "Report fields to include in structured output."}),
    ]
}

fn native_clean_fields() -> Vec<Value> {
    vec![
        json!({"name": "provider", "type": "string", "enum": ["docker"]}),
        json!({"name": "kind", "type": "string", "enum": ["docker-build-cache", "docker-images"]}),
        json!({"name": "changed", "type": "boolean"}),
        json!({"name": "dry_run", "type": "boolean"}),
        json!({"name": "confirmed", "type": "boolean"}),
        json!({"name": "before", "type": "object", "fields": native_resource_fields()}),
        json!({"name": "after", "type": "object", "nullable": true, "fields": native_resource_fields()}),
        json!({"name": "reported_reclaimed_bytes", "type": "integer", "nullable": true}),
        json!({"name": "estimated_removed_bytes", "type": "integer"}),
        json!({"name": "trim", "type": "object", "nullable": true, "description": "Filesystem trim run after the prune when the active Docker endpoint is a Colima VM, whose data disk does not release freed blocks on its own. The byte count is what fstrim reports as submitted for discard, which can include extents discarded before, so it is not host space reclaimed. Null when no trim applies or it failed (see diagnostics).", "fields": [
            {"name": "method", "type": "string", "enum": ["colima-fstrim"]},
            {"name": "profile", "type": "string"},
            {"name": "trim_reported_bytes", "type": "integer", "nullable": true}
        ]}),
        json!({"name": "images", "type": "array", "description": "Unused tagged images the cleanup covers, largest unshared size first. Empty for the build cache.", "items": {"type": "object", "fields": [
            {"name": "reference", "type": "string", "description": "repository:tag, the name the image is removed by."},
            {"name": "id", "type": "string"},
            {"name": "bytes", "type": "integer", "description": "Logical size, including layers shared with other images."},
            {"name": "unique_bytes", "type": "integer", "description": "Size of the layers no other image shares; removal frees at least this."},
            {"name": "created", "type": "string", "nullable": true, "description": "Docker's relative creation time, such as \"5 days ago\"."}
        ]}}),
        json!({"name": "removed_images", "type": "array", "items": {"type": "string"}, "description": "References of the images that were removed."}),
        json!({"name": "skipped_images", "type": "array", "description": "Confirmed images that were kept: Docker refused them, or they changed or gained a container after the preview.", "items": {"type": "object", "fields": [
            {"name": "reference", "type": "string"},
            {"name": "reason", "type": "string"}
        ]}}),
        json!({"name": "diagnostics", "type": "array", "items": {"type": "object", "fields": [
            {"name": "provider", "type": "string"},
            {"name": "kind", "type": "string"},
            {"name": "message", "type": "string"}
        ]}}),
    ]
}

fn native_resource_fields() -> Vec<Value> {
    vec![
        json!({"name": "provider", "type": "string", "enum": ["docker"]}),
        json!({"name": "scope", "type": "string", "enum": ["daemon"]}),
        json!({"name": "kind", "type": "string"}),
        json!({"name": "label", "type": "string"}),
        json!({"name": "total_count", "type": "integer"}),
        json!({"name": "active_count", "type": "integer"}),
        json!({"name": "bytes", "type": "integer"}),
        json!({"name": "reclaimable_bytes", "type": "integer"}),
        json!({"name": "cleanable", "type": "boolean", "description": "True only for resource classes with a bounded, separately confirmed native cleanup flow. Docker build cache in the TUI; unused tagged images are removed with docker clean --unused-images."}),
    ]
}

fn candidate_fields() -> Vec<Value> {
    vec![
        json!({"name": "kind", "type": "string"}),
        json!({"name": "ecosystem", "type": "string"}),
        json!({"name": "scope", "type": "string", "enum": ["project", "global"]}),
        json!({"name": "path", "type": "string"}),
        json!({"name": "label", "type": "string", "nullable": true, "description": "Human-readable name for entries whose path alone does not identify them, such as a simulator device or runtime."}),
        json!({"name": "bytes", "type": "integer"}),
        json!({"name": "allocated_bytes", "type": "integer"}),
        json!({"name": "exclusive_bytes", "type": "integer", "nullable": true, "description": "Allocated bytes that nothing outside the entry shares through clones, snapshots or hard links, so removing it frees at least these. Null when the filesystem or the owning tool does not tell, or when part of the entry cannot be read."}),
        json!({"name": "modified_unix", "type": "integer", "nullable": true}),
        json!({"name": "age_days", "type": "integer", "nullable": true}),
        json!({"name": "protected", "type": "boolean"}),
        json!({"name": "protection_note", "type": "string", "nullable": true, "description": "Why the entry is unprotected although its age alone would protect it, such as an incremental compilation cache or a simulator runtime superseded by a newer one."}),
        json!({"name": "network_restore", "type": "boolean"}),
        json!({"name": "cleanable", "type": "boolean"}),
        json!({"name": "scan_only_reason", "type": "string", "nullable": true, "description": "Why this entry is scan-only although its kind can be cleaned, such as the project file that pins a Rust toolchain or the running device that uses a simulator runtime."}),
    ]
}
