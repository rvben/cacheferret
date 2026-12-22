//! CacheFerret command-line interface.

mod tui;

use std::collections::HashSet;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use cacheferret::{
    Breakdown, CacheCandidate, CleanReport, DiscoveryOptions, Error, NativeCleanReport,
    NativeDiagnostic, NativeReport, NativeResource, OutputFormat, ScanReport, ScopeFilter,
    breakdown, clean_candidates, default_roots, discover, exclusive_bytes, format_bytes,
    format_count, format_minimum_bytes, format_signed_bytes, inspect_docker, outermost,
    preview_docker_build_cache, preview_unused_docker_images, prune_docker_build_cache,
    remove_unused_docker_images, schema, unique_image_bytes,
};
use clap::error::ErrorKind as ClapErrorKind;
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use serde_json::{Map, Value, json};

#[derive(Parser)]
#[command(
    name = "cacheferret",
    version,
    about = "Find and safely clean developer caches across macOS and Linux",
    long_about = "Find and safely clean developer caches across macOS and Linux.\n\nRunning without a command opens the TUI on a terminal and performs a read-only JSON scan when piped. Run `cacheferret schema` for the machine-readable clispec.dev v0.3 contract."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Output format; auto = text on a TTY, JSON when piped.
    #[arg(long, short = 'o', value_enum, default_value = "auto", global = true)]
    output: CliOutput,
}

#[derive(Subcommand)]
enum Command {
    /// Browse caches and press `d` to delete the focused entry.
    Tui(TuiArgs),
    /// Find and size developer caches without changing anything.
    Scan(ScanArgs),
    /// Inspect Docker-managed storage without changing daemon state.
    Docker(DockerArgs),
    /// Safely remove eligible caches after confirmation.
    Clean(CleanArgs),
    /// List every cache kind CacheFerret knows how to identify.
    Catalog(CatalogArgs),
    /// Print the machine-readable clispec.dev v0.3 contract.
    Schema {
        /// Optional command path used to narrow the contract.
        path: Vec<String>,
    },
    /// Generate a shell completion script.
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
}

#[derive(Debug, Clone, Args)]
struct TuiArgs {
    /// Project directory to scan. Repeat for multiple roots.
    #[arg(long = "root", value_name = "PATH")]
    roots: Vec<PathBuf>,

    /// Caches to include: project, global (with recognized temporary storage), or all.
    #[arg(long, value_enum, default_value = "all")]
    scope: CliScope,

    /// Restrict discovery to a cache kind from `cacheferret catalog`.
    #[arg(long = "kind", value_name = "KIND")]
    kinds: Vec<String>,
}

impl Default for TuiArgs {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            scope: CliScope::All,
            kinds: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Args)]
struct CatalogArgs {
    /// Maximum records returned in this page.
    #[arg(long, default_value_t = 100, value_parser = parse_limit)]
    limit: usize,

    /// Zero-based record offset.
    #[arg(long, default_value_t = 0)]
    offset: usize,

    /// Catalog fields to include. Comma-separated or repeatable.
    #[arg(long, value_delimiter = ',', value_name = "FIELD")]
    fields: Vec<String>,
}

#[derive(Debug, Clone, Args)]
struct ScanArgs {
    /// Project directory to scan. Repeat for multiple roots.
    #[arg(long = "root", value_name = "PATH")]
    roots: Vec<PathBuf>,

    /// Caches to include: project, global (with recognized temporary storage), or all.
    #[arg(long, value_enum, default_value = "all")]
    scope: CliScope,

    /// Restrict discovery to a cache kind from `cacheferret catalog`.
    #[arg(long = "kind", value_name = "KIND")]
    kinds: Vec<String>,

    /// Consider caches modified within this many days protected.
    #[arg(long, default_value_t = 7)]
    protect_days: u64,

    /// Maximum records returned in this page.
    #[arg(long, default_value_t = 100, value_parser = parse_limit)]
    limit: usize,

    /// Zero-based record offset.
    #[arg(long, default_value_t = 0)]
    offset: usize,

    /// Candidate fields to include. Comma-separated or repeatable.
    #[arg(long, value_delimiter = ',', value_name = "FIELD")]
    fields: Vec<String>,
}

#[derive(Debug, Clone, Args)]
struct DockerArgs {
    #[command(subcommand)]
    command: Option<DockerCommand>,

    #[command(flatten)]
    inspection: DockerInspectionArgs,
}

#[derive(Debug, Clone, Subcommand)]
enum DockerCommand {
    /// Prune ordinary Docker build cache, or with --unused-images remove tagged
    /// images no container uses, after a fresh preview and confirmation.
    Clean(DockerCleanArgs),
}

#[derive(Debug, Clone, Args)]
struct DockerInspectionArgs {
    /// Maximum records returned in this page.
    #[arg(long, default_value_t = 100, value_parser = parse_limit)]
    limit: usize,

    /// Zero-based record offset.
    #[arg(long, default_value_t = 0)]
    offset: usize,

    /// Native resource fields to include. Comma-separated or repeatable.
    #[arg(long, value_delimiter = ',', value_name = "FIELD")]
    fields: Vec<String>,
}

#[derive(Debug, Clone, Args)]
struct DockerCleanArgs {
    /// Remove tagged images that no container, running or stopped, uses,
    /// instead of pruning the build cache. They must be downloaded or rebuilt
    /// again before use.
    #[arg(long)]
    unused_images: bool,

    /// Preview the cleanup without changing Docker state.
    #[arg(long)]
    dry_run: bool,

    /// Confirm the cleanup non-interactively.
    #[arg(long, short = 'y')]
    yes: bool,

    /// Report fields to include in structured output.
    #[arg(long, value_delimiter = ',', value_name = "FIELD")]
    fields: Vec<String>,
}

impl Default for ScanArgs {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            scope: CliScope::All,
            kinds: Vec::new(),
            protect_days: 7,
            limit: 100,
            offset: 0,
            fields: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Args)]
struct CleanArgs {
    /// Project directory to scan. Repeat for multiple roots.
    #[arg(long = "root", value_name = "PATH")]
    roots: Vec<PathBuf>,

    /// Caches to clean: project, global (with recognized temporary storage), or all.
    #[arg(long, value_enum, default_value = "project")]
    scope: CliScope,

    /// Restrict cleanup to a cache kind from `cacheferret catalog`.
    #[arg(long = "kind", value_name = "KIND")]
    kinds: Vec<String>,

    /// Protect caches modified within this many days.
    #[arg(long, default_value_t = 7)]
    protect_days: u64,

    /// Include recently modified caches that are protected by default.
    #[arg(long)]
    include_recent: bool,

    /// Report what would be removed without changing the filesystem.
    #[arg(long)]
    dry_run: bool,

    /// Confirm cleanup non-interactively.
    #[arg(long, short = 'y')]
    yes: bool,

    /// Report fields to include in structured output.
    #[arg(long, value_delimiter = ',', value_name = "FIELD")]
    fields: Vec<String>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliScope {
    All,
    Project,
    Global,
}

impl From<CliScope> for ScopeFilter {
    fn from(value: CliScope) -> Self {
        match value {
            CliScope::All => ScopeFilter::All,
            CliScope::Project => ScopeFilter::Project,
            CliScope::Global => ScopeFilter::Global,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliOutput {
    Auto,
    Json,
    Text,
}

impl CliOutput {
    fn resolve(self) -> OutputFormat {
        match self {
            CliOutput::Json => OutputFormat::Json,
            CliOutput::Text => OutputFormat::Text,
            CliOutput::Auto if std::io::stdout().is_terminal() => OutputFormat::Text,
            CliOutput::Auto => OutputFormat::Json,
        }
    }
}

fn main() -> ExitCode {
    let fallback_format = format_from_argv();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return handle_clap_error(error, fallback_format),
    };
    let format = cli.output.resolve();

    let result = match cli.command {
        Some(Command::Tui(args)) => return run_tui(args, cli.output),
        Some(Command::Schema { path }) => {
            println!("{}", schema::contract_json(&path));
            return ExitCode::SUCCESS;
        }
        Some(Command::Completions { shell }) => {
            let mut command = Cli::command();
            let name = command.get_name().to_owned();
            clap_complete::generate(shell, &mut command, name, &mut std::io::stdout());
            return ExitCode::SUCCESS;
        }
        Some(Command::Catalog(args)) => run_catalog(args, format),
        Some(Command::Scan(args)) => run_scan(args, format),
        Some(Command::Docker(args)) => {
            let DockerArgs {
                command,
                inspection,
            } = args;
            match command {
                Some(DockerCommand::Clean(args)) => run_docker_clean(args, format),
                None => run_docker(inspection, format),
            }
        }
        Some(Command::Clean(args)) => run_clean(args, format),
        None if cli.output == CliOutput::Auto
            && std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal() =>
        {
            return run_tui(TuiArgs::default(), cli.output);
        }
        None => run_scan(ScanArgs::default(), format),
    };

    match result {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            emit_error(&error, format);
            ExitCode::from(error.exit_code())
        }
    }
}

fn run_docker(args: DockerInspectionArgs, format: OutputFormat) -> Result<String, Error> {
    validate_field_set(&args.fields, &NATIVE_RESOURCE_FIELDS)?;
    let report = inspect_docker();
    let total = report.resources.len();
    let end = args.offset.saturating_add(args.limit).min(total);
    let page = if args.offset >= total {
        &[]
    } else {
        &report.resources[args.offset..end]
    };

    Ok(match format {
        OutputFormat::Json => {
            let items = page
                .iter()
                .map(|resource| project_native_fields(resource, &args.fields))
                .collect::<Vec<_>>();
            json!({
                "provider": report.provider,
                "available": report.available,
                "items": items,
                "total": total,
                "total_bytes": report.total_bytes(),
                "total_reclaimable_bytes": report.total_reclaimable_bytes(),
                "returned": page.len(),
                "offset": args.offset,
                "limit": args.limit,
                "truncated": end < total,
                "diagnostics": report.diagnostics,
            })
            .to_string()
        }
        OutputFormat::Text => render_docker_text(&report, page, end < total),
    })
}

fn run_docker_clean(args: DockerCleanArgs, format: OutputFormat) -> Result<String, Error> {
    validate_field_set(&args.fields, &NATIVE_CLEAN_FIELDS)?;
    if args.unused_images {
        return run_docker_image_clean(args, format);
    }
    let before = preview_docker_build_cache().map_err(native_error)?;
    let report = if args.dry_run {
        NativeCleanReport::preview(before, true, false)
    } else if before.reclaimable_bytes == 0 {
        NativeCleanReport::preview(before, false, true)
    } else {
        let confirmed = if args.yes {
            true
        } else if !std::io::stdin().is_terminal() {
            return Err(Error::NativeConfirmationRequired {
                provider: "Docker".to_owned(),
                kind: "build cache".to_owned(),
            });
        } else {
            prompt_for_docker_confirmation(&before)?
        };
        if confirmed {
            prune_docker_build_cache().map_err(native_error)?
        } else {
            NativeCleanReport::preview(before, false, false)
        }
    };
    Ok(render_docker_clean(&report, format, &args.fields))
}

fn run_docker_image_clean(args: DockerCleanArgs, format: OutputFormat) -> Result<String, Error> {
    let unused = preview_unused_docker_images().map_err(native_error)?;
    let report = if args.dry_run {
        NativeCleanReport::images_preview(unused, true, false)
    } else if unused.images.is_empty() {
        NativeCleanReport::images_preview(unused, false, true)
    } else {
        let confirmed = if args.yes {
            true
        } else if !std::io::stdin().is_terminal() {
            return Err(Error::NativeConfirmationRequired {
                provider: "Docker".to_owned(),
                kind: "unused images".to_owned(),
            });
        } else {
            let mut question = image_plan_lines(&unused.images, "Remove");
            question.push(
                "Containers and volumes are not touched. Remove these images? [y/N] ".to_owned(),
            );
            ask(&question.join("\n"))?
        };
        if confirmed {
            remove_unused_docker_images(&unused.images).map_err(native_error)?
        } else {
            NativeCleanReport::images_preview(unused, false, false)
        }
    };
    Ok(render_docker_clean(&report, format, &args.fields))
}

/// A heading with the count and the space freed at least, one line per image,
/// and the cost of getting them back.
fn image_plan_lines(images: &[cacheferret::DockerImage], verb: &str) -> Vec<String> {
    let mut lines = vec![format!(
        "{verb} {}; at least {} freed",
        format_count(images.len(), "unused Docker image", "unused Docker images"),
        format_bytes(unique_image_bytes(images))
    )];
    lines.extend(images.iter().map(|image| {
        format!(
            "  {:>10}  {}{}",
            format_bytes(image.unique_bytes),
            image.reference,
            image
                .created
                .as_ref()
                .map_or(String::new(), |created| format!("  (created {created})"))
        )
    }));
    lines.push("Each image must be downloaded or rebuilt again before it can be used.".to_owned());
    lines
}

fn native_error(diagnostic: NativeDiagnostic) -> Error {
    if matches!(
        diagnostic.kind.as_str(),
        "invalid_output" | "duplicate_output" | "missing_class" | "empty_output"
    ) {
        Error::NativeProtocol {
            provider: diagnostic.provider,
            message: diagnostic.message,
        }
    } else {
        Error::NativeUnavailable {
            provider: diagnostic.provider,
            message: diagnostic.message,
        }
    }
}

fn prompt_for_docker_confirmation(resource: &NativeResource) -> Result<bool, Error> {
    ask(&format!(
        "Prune Docker build cache ({} reclaimable of {} used)? Rebuilding may require downloads. [y/N] ",
        format_bytes(resource.reclaimable_bytes),
        format_bytes(resource.bytes)
    ))
}

/// Ask on stderr and read a yes or no from stdin; anything but yes declines.
fn ask(question: &str) -> Result<bool, Error> {
    eprint!("{question}");
    std::io::stderr().flush().map_err(|source| Error::Io {
        path: PathBuf::from("<stderr>"),
        source,
    })?;
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|source| Error::Io {
            path: PathBuf::from("<stdin>"),
            source,
        })?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn run_tui(args: TuiArgs, output: CliOutput) -> ExitCode {
    let format = output.resolve();
    if output == CliOutput::Json {
        let error = Error::Usage {
            message: "the TUI does not produce JSON; use `cacheferret scan --output json`"
                .to_owned(),
        };
        emit_error(&error, format);
        return ExitCode::from(error.exit_code());
    }
    let roots = if args.roots.is_empty() {
        default_roots()
    } else {
        args.roots
    };
    match tui::run(tui::Options {
        roots,
        scope: args.scope.into(),
        kinds: args.kinds,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            emit_error(&error, format);
            ExitCode::from(error.exit_code())
        }
    }
}

fn run_scan(args: ScanArgs, format: OutputFormat) -> Result<String, Error> {
    validate_fields(&args.fields)?;
    let roots = if args.roots.is_empty() {
        default_roots()
    } else {
        args.roots
    };
    let report = discover(&DiscoveryOptions {
        roots,
        scope: args.scope.into(),
        kinds: args.kinds,
        protect_days: args.protect_days,
    })?;

    let total = report.candidates.len();
    let parts = breakdown(&report.candidates, args.protect_days);
    let end = args.offset.saturating_add(args.limit).min(total);
    let page = if args.offset >= total {
        &[]
    } else {
        &report.candidates[args.offset..end]
    };

    Ok(match format {
        OutputFormat::Json => {
            let total_exclusive = report.total_exclusive();
            let items: Vec<Value> = page
                .iter()
                .map(|candidate| project_fields(candidate, &args.fields))
                .collect();
            json!({
                "items": items,
                "total": total,
                "total_bytes": report.total_bytes(),
                "total_allocated_bytes": report.total_allocated_bytes(),
                "total_exclusive_bytes": total_exclusive.bytes,
                "exclusive_unknown": total_exclusive.unknown,
                "cleanable_bytes": parts.cleanable_bytes,
                "protected_bytes": parts.protected_bytes,
                "scan_only_bytes": parts.scan_only_bytes,
                "returned": page.len(),
                "offset": args.offset,
                "limit": args.limit,
                "truncated": end < total,
                "warnings": report.warnings,
            })
            .to_string()
        }
        OutputFormat::Text => render_scan_text(&report, page, parts, end < total),
    })
}

fn run_catalog(args: CatalogArgs, format: OutputFormat) -> Result<String, Error> {
    validate_field_set(&args.fields, &CATALOG_FIELDS)?;
    let entries = cacheferret::catalog();
    let total = entries.len();
    let end = args.offset.saturating_add(args.limit).min(total);
    let page = if args.offset >= total {
        &[]
    } else {
        &entries[args.offset..end]
    };
    Ok(match format {
        OutputFormat::Json => {
            let items: Vec<Value> = page
                .iter()
                .map(|entry| {
                    project_object(
                        serde_json::to_value(entry).expect("catalog entry serializes"),
                        &args.fields,
                    )
                })
                .collect();
            json!({
                "items": items,
                "total": total,
                "returned": page.len(),
                "offset": args.offset,
                "limit": args.limit,
                "truncated": end < total,
            })
            .to_string()
        }
        OutputFormat::Text => {
            let mut lines = vec!["KIND\tECOSYSTEM\tSCOPE\tRESTORE\tCLEAN".to_owned()];
            lines.extend(page.iter().map(|entry| {
                format!(
                    "{}\t{}\t{}\t{}\t{}",
                    entry.kind,
                    entry.ecosystem,
                    entry.scope.as_str(),
                    if entry.network_restore {
                        "network"
                    } else {
                        "local"
                    },
                    if entry.cleanable { "yes" } else { "scan-only" }
                )
            }));
            lines.join("\n")
        }
    })
}

fn run_clean(args: CleanArgs, format: OutputFormat) -> Result<String, Error> {
    validate_clean_fields(&args.fields)?;
    let roots = if args.roots.is_empty() {
        default_roots()
    } else {
        args.roots
    };
    let scan = discover(&DiscoveryOptions {
        roots,
        scope: args.scope.into(),
        kinds: args.kinds,
        protect_days: args.protect_days,
    })?;
    for warning in &scan.warnings {
        eprintln!("warning: {warning}");
    }

    let policy_skipped = scan
        .candidates
        .iter()
        .filter(|candidate| !candidate.cleanable)
        .count();
    let protected_skipped = scan
        .candidates
        .iter()
        .filter(|candidate| candidate.cleanable && candidate.protected && !args.include_recent)
        .count();
    let eligible: Vec<CacheCandidate> = scan
        .candidates
        .into_iter()
        .filter(|candidate| candidate.cleanable && (args.include_recent || !candidate.protected))
        .collect();

    let mut report = if args.dry_run {
        clean_candidates(&eligible, true)
    } else if eligible.is_empty() {
        let mut empty = clean_candidates(&eligible, true);
        empty.dry_run = false;
        empty
    } else if args.yes {
        clean_candidates(&eligible, false)
    } else if !std::io::stdin().is_terminal() {
        return Err(Error::ConfirmationRequired {
            count: outermost(&eligible).len(),
        });
    } else if ask(&confirmation_text(&eligible))? {
        clean_candidates(&eligible, false)
    } else {
        let mut declined = clean_candidates(&eligible, true);
        declined.dry_run = false;
        declined
    };
    report.protected_skipped = protected_skipped;
    report.policy_skipped += policy_skipped;

    if !report.dry_run
        && report.confirmed
        && report.selected > 0
        && report.skipped == report.selected
    {
        return Err(Error::Conflict {
            message: format!(
                "{} refused during final validation",
                match report.selected {
                    1 => "the selected target was".to_owned(),
                    count => format!("all {count} selected targets were"),
                }
            ),
        });
    }

    Ok(render_clean(&report, format, &args.fields))
}

/// The targets and the question. A cache inside another target goes with it, so
/// only the outer one is listed and counted, as in the cleanup itself.
fn confirmation_text(candidates: &[CacheCandidate]) -> String {
    let candidates = outermost(candidates);
    let bytes: u64 = candidates.iter().map(|candidate| candidate.bytes).sum();
    let allocated_bytes: u64 = candidates
        .iter()
        .map(|candidate| candidate.allocated_bytes)
        .sum();
    let downloads = candidates
        .iter()
        .filter(|candidate| candidate.network_restore)
        .count();
    let mut text = "APPARENT\tALLOCATED\tFREES\tRESTORE\tKIND\tPATH\n".to_owned();
    for candidate in &candidates {
        text.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            format_bytes(candidate.bytes),
            format_bytes(candidate.allocated_bytes),
            frees_column(candidate.exclusive_bytes),
            if candidate.network_restore {
                "network"
            } else {
                "local"
            },
            candidate.kind,
            candidate.display_name()
        ));
    }
    text.push_str(&format!(
        "Clean {} ({} apparent, {} allocated{})? {}[y/N] ",
        format_count(candidates.len(), "cache", "caches"),
        format_bytes(bytes),
        format_bytes(allocated_bytes),
        exclusive_bytes(candidates.iter().copied())
            .describe()
            .map_or_else(String::new, |frees| format!(", {frees}")),
        match downloads {
            0 => String::new(),
            1 => "1 requires a download to restore. ".to_owned(),
            count => format!("{count} require downloads to restore. "),
        }
    ));
    text
}

/// The least that deleting a cache frees, `?` when that is unknown.
fn frees_column(exclusive_bytes: Option<u64>) -> String {
    exclusive_bytes.map_or_else(
        || "?".to_owned(),
        |bytes| format!(">={}", format_minimum_bytes(bytes)),
    )
}

fn render_scan_text(
    report: &ScanReport,
    page: &[CacheCandidate],
    parts: Breakdown,
    truncated: bool,
) -> String {
    let warnings = &report.warnings;
    let mut lines = vec![
        format!(
            "Found {} using {} apparent ({} allocated){}",
            format_count(
                report.candidates.len(),
                "storage location",
                "storage locations"
            ),
            format_bytes(parts.total_bytes()),
            format_bytes(report.total_allocated_bytes()),
            if truncated { " (output truncated)" } else { "" }
        ),
        format!(
            "{} cleanable now, {} protected as recent, {} scan-only",
            format_bytes(parts.cleanable_bytes),
            format_bytes(parts.protected_bytes),
            format_bytes(parts.scan_only_bytes),
        ),
    ];
    if let Some(frees) = report
        .deletable_exclusive()
        .and_then(|exclusive| exclusive.describe())
    {
        let subject = if report.candidates.iter().all(|cache| cache.cleanable) {
            "all of it"
        } else {
            "everything but the scan-only caches"
        };
        lines.push(format!("Deleting {subject} {frees}"));
    }
    lines.push("APPARENT\tALLOCATED\tFREES\tAGE\tSCOPE\tKIND\tPATH".to_owned());
    lines.extend(page.iter().map(|candidate| {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}{}",
            format_bytes(candidate.bytes),
            format_bytes(candidate.allocated_bytes),
            frees_column(candidate.exclusive_bytes),
            candidate
                .age_days
                .map_or_else(|| "?".to_owned(), |days| format!("{days}d")),
            candidate.scope.as_str(),
            candidate.kind,
            candidate.display_name(),
            scan_text_note(candidate)
        )
    }));
    if !warnings.is_empty() {
        // Many directories can be unreadable, so the few warnings about
        // anything else come first.
        let (paths, others): (Vec<&String>, Vec<&String>) = warnings
            .iter()
            .partition(|warning| warning.starts_with('/'));
        lines.push(format!(
            "{}:",
            format_count(warnings.len(), "warning", "warnings")
        ));
        lines.extend(
            others
                .into_iter()
                .chain(paths)
                .take(MAX_TEXT_WARNINGS)
                .map(|warning| format!("  {warning}")),
        );
        if warnings.len() > MAX_TEXT_WARNINGS {
            lines.push(format!(
                "  and {} more; --output json lists every warning",
                warnings.len() - MAX_TEXT_WARNINGS
            ));
        }
    }
    lines.join("\n")
}

/// Warnings printed in full after a text scan.
const MAX_TEXT_WARNINGS: usize = 20;

/// What routine cleaning does differently for this cache, if anything.
fn scan_text_note(candidate: &CacheCandidate) -> String {
    if !candidate.cleanable {
        return candidate.scan_only_reason.as_ref().map_or_else(
            || " [scan-only]".to_owned(),
            |reason| format!(" [scan-only: {reason}]"),
        );
    }
    match (&candidate.protection_note, candidate.protected) {
        (_, true) => " [protected]".to_owned(),
        (Some(note), false) => format!(" [{note}]"),
        (None, false) => String::new(),
    }
}

fn render_docker_text(report: &NativeReport, page: &[NativeResource], truncated: bool) -> String {
    if !report.available {
        let detail = report
            .diagnostics
            .first()
            .map_or("Docker is unavailable", |diagnostic| {
                diagnostic.message.as_str()
            });
        return format!("Docker storage unavailable: {detail}");
    }

    let mut lines = vec![format!(
        "Docker uses {}; {} is potentially reclaimable{}",
        format_bytes(report.total_bytes()),
        format_bytes(report.total_reclaimable_bytes()),
        if truncated { " (output truncated)" } else { "" }
    )];
    lines.push("RECLAIMABLE\tSIZE\tACTIVE\tTOTAL\tKIND".to_owned());
    lines.extend(page.iter().map(|resource| {
        format!(
            "{}\t{}\t{}\t{}\t{}",
            format_bytes(resource.reclaimable_bytes),
            format_bytes(resource.bytes),
            resource.active_count,
            resource.total_count,
            resource.kind
        )
    }));
    lines.extend(
        report
            .diagnostics
            .iter()
            .map(|diagnostic| format!("Diagnostic: {}", diagnostic.message)),
    );
    lines.join("\n")
}

fn render_docker_clean(
    report: &NativeCleanReport,
    format: OutputFormat,
    fields: &[String],
) -> String {
    match format {
        OutputFormat::Json => {
            let value = serde_json::to_value(report).expect("native clean report serializes");
            project_object(value, fields).to_string()
        }
        OutputFormat::Text => {
            let mut lines = if report.kind == "docker-images" {
                image_clean_lines(report)
            } else if report.dry_run {
                vec![format!(
                    "Would prune Docker build cache; {} reclaimable of {} used; rebuilding may require downloads",
                    format_bytes(report.before.reclaimable_bytes),
                    format_bytes(report.before.bytes)
                )]
            } else if report.before.reclaimable_bytes == 0 {
                vec!["Docker build cache is already clean; nothing changed".to_owned()]
            } else if !report.confirmed {
                vec!["Docker build cache prune cancelled; nothing changed".to_owned()]
            } else if let Some(bytes) = report.reported_reclaimed_bytes {
                vec![format!(
                    "Pruned Docker build cache; {} reported reclaimed",
                    format_bytes(bytes)
                )]
            } else if report.estimated_removed_bytes > 0 {
                vec![format!(
                    "Pruned Docker build cache; {} estimated removed",
                    format_bytes(report.estimated_removed_bytes)
                )]
            } else {
                vec![
                    "Docker build cache prune completed; no reclaimed bytes were reported"
                        .to_owned(),
                ]
            };
            if let Some(trim) = &report.trim {
                lines.push(match trim.trim_reported_bytes {
                    Some(bytes) => format!(
                        "fstrim reported {} trimmed (Colima profile {}); not a measure of space returned to the host",
                        format_bytes(bytes),
                        trim.profile
                    ),
                    None => format!(
                        "Ran fstrim to return freed space to the host (Colima profile {})",
                        trim.profile
                    ),
                });
            }
            lines.extend(
                report
                    .diagnostics
                    .iter()
                    .map(|diagnostic| format!("Diagnostic: {}", diagnostic.message)),
            );
            lines.join("\n")
        }
    }
}

fn image_clean_lines(report: &NativeCleanReport) -> Vec<String> {
    if report.dry_run {
        let mut lines = image_plan_lines(&report.images, "Would remove");
        lines.push("Containers and volumes are not touched.".to_owned());
        return lines;
    }
    if report.images.is_empty() {
        return vec!["No unused tagged Docker images; nothing changed".to_owned()];
    }
    if !report.confirmed {
        return vec!["Docker image removal cancelled; nothing changed".to_owned()];
    }
    let mut lines = vec![format!(
        "Removed {} of {}; {} estimated removed",
        report.removed_images.len(),
        format_count(
            report.images.len(),
            "unused Docker image",
            "unused Docker images"
        ),
        format_bytes(report.estimated_removed_bytes)
    )];
    lines.extend(
        report
            .removed_images
            .iter()
            .map(|reference| format!("Removed {reference}")),
    );
    lines.extend(
        report
            .skipped_images
            .iter()
            .map(|image| format!("Kept {}: {}", image.reference, image.reason)),
    );
    lines
}

fn render_clean(report: &CleanReport, format: OutputFormat, fields: &[String]) -> String {
    match format {
        OutputFormat::Json => {
            let value = serde_json::to_value(report).expect("clean report serializes");
            project_object(value, fields).to_string()
        }
        OutputFormat::Text => {
            let mut summary = format!(
                "{} {} of {}; {} protected; {} scan-only; {} apparent, {} allocated{}",
                if report.dry_run {
                    "Would clean"
                } else {
                    "Cleaned"
                },
                if report.dry_run {
                    report.selected
                } else {
                    report.cleaned
                },
                format_count(report.selected, "selected cache", "selected caches"),
                report.protected_skipped,
                report.policy_skipped,
                format_bytes(if report.dry_run {
                    report.bytes_selected
                } else {
                    report.apparent_bytes_removed
                }),
                format_bytes(if report.dry_run {
                    report.allocated_bytes_selected
                } else {
                    report.allocated_bytes_removed_estimate
                }),
                if report.skipped > 0 {
                    format!("; {} refused during final validation", report.skipped)
                } else {
                    String::new()
                }
            );
            if report.dry_run
                && let Some(bytes) = report.exclusive_bytes_selected
            {
                summary.push_str(&format!("; frees at least {}", format_minimum_bytes(bytes)));
            }
            if !report.deferred_paths.is_empty() {
                summary.push_str(&format!(
                    "; {} accepted but not finished by the owning tool, size not counted as freed",
                    format_count(report.deferred_paths.len(), "removal", "removals")
                ));
            }
            if !report.dry_run {
                match report.filesystem_deltas.as_slice() {
                    [delta] => summary.push_str(&format!(
                        "; observed disk-free change {} net",
                        format_signed_bytes(delta.delta_bytes)
                    )),
                    deltas if !deltas.is_empty() => summary.push_str(&format!(
                        "; observed disk-free changes on {} filesystems (reported separately in JSON)",
                        deltas.len()
                    )),
                    _ => summary.push_str("; observed disk-free change unavailable"),
                }
            }
            if !report.dry_run && report.filesystem_deltas.len() > 1 {
                let mut lines = vec![
                    summary,
                    "NET_CHANGE\tFREE_BEFORE\tFREE_AFTER\tFILESYSTEM_PROBE".to_owned(),
                ];
                lines.extend(report.filesystem_deltas.iter().map(|delta| {
                    format!(
                        "{}\t{}\t{}\t{}",
                        format_signed_bytes(delta.delta_bytes),
                        format_bytes(delta.free_bytes_before),
                        format_bytes(delta.free_bytes_after),
                        delta.probe_path.display()
                    )
                }));
                return lines.join("\n");
            }
            if !report.dry_run || report.selected_targets.is_empty() {
                return summary;
            }
            let mut lines = vec![
                summary,
                "APPARENT\tALLOCATED\tFREES\tRESTORE\tKIND\tPATH".to_owned(),
            ];
            lines.extend(report.selected_targets.iter().map(|target| {
                format!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    format_bytes(target.bytes),
                    format_bytes(target.allocated_bytes),
                    frees_column(target.exclusive_bytes),
                    if target.network_restore {
                        "network"
                    } else {
                        "local"
                    },
                    target.kind,
                    target
                        .label
                        .as_ref()
                        .map_or_else(|| target.path.display().to_string(), Clone::clone)
                )
            }));
            lines.join("\n")
        }
    }
}

const CANDIDATE_FIELDS: [&str; 15] = [
    "kind",
    "ecosystem",
    "scope",
    "path",
    "label",
    "bytes",
    "allocated_bytes",
    "exclusive_bytes",
    "modified_unix",
    "age_days",
    "protected",
    "protection_note",
    "network_restore",
    "cleanable",
    "scan_only_reason",
];

const CATALOG_FIELDS: [&str; 6] = [
    "kind",
    "ecosystem",
    "scope",
    "description",
    "network_restore",
    "cleanable",
];

const NATIVE_RESOURCE_FIELDS: [&str; 9] = [
    "provider",
    "kind",
    "label",
    "total_count",
    "active_count",
    "bytes",
    "reclaimable_bytes",
    "cleanable",
    "scope",
];

const NATIVE_CLEAN_FIELDS: [&str; 14] = [
    "provider",
    "kind",
    "changed",
    "dry_run",
    "confirmed",
    "before",
    "after",
    "reported_reclaimed_bytes",
    "estimated_removed_bytes",
    "trim",
    "images",
    "removed_images",
    "skipped_images",
    "diagnostics",
];

const CLEAN_FIELDS: [&str; 21] = [
    "changed",
    "dry_run",
    "confirmed",
    "selected",
    "cleaned",
    "skipped",
    "protected_skipped",
    "policy_skipped",
    "network_restore_selected",
    "bytes_selected",
    "apparent_bytes_selected",
    "allocated_bytes_selected",
    "exclusive_bytes_selected",
    "bytes_reclaimed_estimate",
    "apparent_bytes_removed",
    "allocated_bytes_removed_estimate",
    "filesystem_deltas",
    "selected_targets",
    "cleaned_paths",
    "deferred_paths",
    "skipped_paths",
];

fn validate_fields(fields: &[String]) -> Result<(), Error> {
    let allowed: HashSet<&str> = CANDIDATE_FIELDS.into_iter().collect();
    if let Some(field) = fields
        .iter()
        .find(|field| !allowed.contains(field.as_str()))
    {
        return Err(Error::InvalidInput {
            message: format!(
                "unknown field {field:?}; expected one of {}",
                CANDIDATE_FIELDS.join(", ")
            ),
        });
    }
    Ok(())
}

fn validate_clean_fields(fields: &[String]) -> Result<(), Error> {
    validate_field_set(fields, &CLEAN_FIELDS)
}

fn validate_field_set(fields: &[String], allowed_fields: &[&str]) -> Result<(), Error> {
    let allowed: HashSet<&str> = allowed_fields.iter().copied().collect();
    if let Some(field) = fields
        .iter()
        .find(|field| !allowed.contains(field.as_str()))
    {
        return Err(Error::InvalidInput {
            message: format!(
                "unknown field {field:?}; expected one of {}",
                allowed_fields.join(", ")
            ),
        });
    }
    Ok(())
}

fn parse_limit(value: &str) -> Result<usize, String> {
    let parsed: usize = value
        .parse()
        .map_err(|_| "limit must be an integer from 1 through 1000".to_owned())?;
    if (1..=1000).contains(&parsed) {
        Ok(parsed)
    } else {
        Err("limit must be from 1 through 1000".to_owned())
    }
}

fn project_fields(candidate: &CacheCandidate, fields: &[String]) -> Value {
    let value = serde_json::to_value(candidate).expect("candidate serializes");
    project_object(value, fields)
}

fn project_native_fields(resource: &NativeResource, fields: &[String]) -> Value {
    let value = serde_json::to_value(resource).expect("native resource serializes");
    project_object(value, fields)
}

fn project_object(value: Value, fields: &[String]) -> Value {
    if fields.is_empty() {
        return value;
    }
    let source = value.as_object().expect("candidate is an object");
    let mut selected = Map::new();
    for field in fields {
        if let Some(value) = source.get(field) {
            selected.insert(field.clone(), value.clone());
        }
    }
    Value::Object(selected)
}

fn format_from_argv() -> OutputFormat {
    let args: Vec<String> = std::env::args().collect();
    for (index, arg) in args.iter().enumerate() {
        if (arg == "--output" || arg == "-o")
            && let Some(value) = args.get(index + 1)
        {
            return if value == "text" {
                OutputFormat::Text
            } else {
                OutputFormat::Json
            };
        }
        if let Some(value) = arg.strip_prefix("--output=") {
            return if value == "text" {
                OutputFormat::Text
            } else {
                OutputFormat::Json
            };
        }
    }
    if std::io::stderr().is_terminal() {
        OutputFormat::Text
    } else {
        OutputFormat::Json
    }
}

fn handle_clap_error(error: clap::Error, format: OutputFormat) -> ExitCode {
    match error.kind() {
        ClapErrorKind::DisplayHelp
        | ClapErrorKind::DisplayVersion
        | ClapErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            let _ = error.print();
            ExitCode::SUCCESS
        }
        _ => {
            let error = Error::Usage {
                message: error.to_string().trim().to_owned(),
            };
            emit_error(&error, format);
            ExitCode::from(error.exit_code())
        }
    }
}

fn emit_error(error: &Error, format: OutputFormat) {
    match format {
        OutputFormat::Text => {
            eprintln!("Error: {error}");
            if let Some(hint) = error.hint() {
                eprintln!("Hint: {hint}");
            }
        }
        OutputFormat::Json => {
            let mut body = Map::new();
            body.insert("kind".to_owned(), json!(error.kind()));
            body.insert("message".to_owned(), json!(error.to_string()));
            body.insert("exit_code".to_owned(), json!(error.exit_code()));
            body.insert("retryable".to_owned(), json!(error.retryable()));
            if let Some(hint) = error.hint() {
                body.insert("hint".to_owned(), json!(hint));
            }
            eprintln!("{}", json!({"error": body}));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_confirmation_lists_and_counts_a_nested_cache_once() {
        let temp = tempfile::tempdir().unwrap();
        let incremental = temp.path().join("target/debug/incremental");
        fs::create_dir_all(&incremental).unwrap();
        fs::write(temp.path().join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();
        fs::create_dir(temp.path().join("target/debug/.fingerprint")).unwrap();
        fs::write(temp.path().join("target/debug/.cargo-lock"), "").unwrap();
        fs::write(incremental.join("state"), [0_u8; 32]).unwrap();
        let report = discover(&DiscoveryOptions {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        })
        .unwrap();
        assert_eq!(report.candidates.len(), 2);

        let text = confirmation_text(&report.candidates);
        assert_eq!(text.lines().count(), 3, "{text}");
        assert!(text.contains("Clean 1 cache (32 B apparent"), "{text}");
    }

    #[test]
    fn a_text_scan_counts_one_location_and_says_what_deleting_covers() {
        let temp = tempfile::tempdir().unwrap();
        let modules = temp.path().join("node_modules");
        fs::create_dir(&modules).unwrap();
        fs::write(temp.path().join("package.json"), "{}").unwrap();
        fs::write(modules.join("state"), [0_u8; 32]).unwrap();
        let mut report = discover(&DiscoveryOptions {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        })
        .unwrap();
        assert_eq!(report.candidates.len(), 1);
        report.candidates[0].exclusive_bytes = Some(4096);
        let render = |report: &ScanReport| {
            let parts = breakdown(&report.candidates, 7);
            render_scan_text(report, &report.candidates, parts, false)
        };

        let one = render(&report);
        assert!(one.starts_with("Found 1 storage location using "), "{one}");
        assert!(one.contains("\tproject\tnode-modules\t"), "{one}");
        assert!(
            one.contains("\nDeleting all of it frees at least 4.0 KiB\n"),
            "{one}"
        );

        let mut kept = report.candidates[0].clone();
        kept.cleanable = false;
        report.candidates.push(kept);
        let both = render(&report);
        assert!(
            both.starts_with("Found 2 storage locations using "),
            "{both}"
        );
        assert!(
            both.contains(
                "\nDeleting everything but the scan-only caches frees at least 4.0 KiB\n"
            ),
            "{both}"
        );
    }
}
