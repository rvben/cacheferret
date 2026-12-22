//! Interactive terminal workspace for browsing and deleting caches.

mod snapshot;

use std::collections::{HashMap, HashSet};
use std::env;
use std::io::{IsTerminal, Stdout};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use cacheferret::{
    Breakdown, CacheCandidate, CacheScope, CleanReport, DiscoveredCache, DiscoveryEvent,
    DiscoveryOptions, Error, NativeCleanReport, NativeDiagnostic, NativeReport, NativeResource,
    ScanReport, ScopeFilter, breakdown, clean_candidates, discover_with_progress_prioritized,
    exclusive_bytes, format_bytes, format_count, format_signed_bytes, inspect_docker, outermost,
    preview_docker_build_cache, prune_docker_build_cache,
};
use crossterm::cursor;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};
use ratatui::{Frame, Terminal};

use self::snapshot::RememberedCache;

const RECENT_DAYS: u64 = 7;
const LARGE_CACHE_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Palette {
    bg: Color,
    surface: Color,
    surface_active: Color,
    text: Color,
    muted: Color,
    accent: Color,
    info: Color,
    success: Color,
    danger: Color,
}

impl Palette {
    const TRUECOLOR: Self = Self {
        bg: Color::Rgb(7, 18, 30),
        surface: Color::Rgb(13, 31, 49),
        surface_active: Color::Rgb(24, 50, 72),
        text: Color::Rgb(236, 240, 239),
        muted: Color::Rgb(151, 169, 178),
        accent: Color::Rgb(211, 139, 86),
        info: Color::Rgb(65, 196, 201),
        success: Color::Rgb(104, 211, 145),
        danger: Color::Rgb(243, 113, 116),
    };

    const ANSI256: Self = Self {
        bg: Color::Indexed(233),
        surface: Color::Indexed(234),
        surface_active: Color::Indexed(24),
        text: Color::Indexed(255),
        muted: Color::Indexed(109),
        accent: Color::Indexed(173),
        info: Color::Indexed(44),
        success: Color::Indexed(114),
        danger: Color::Indexed(210),
    };

    const ANSI16: Self = Self {
        bg: Color::Black,
        surface: Color::Black,
        surface_active: Color::DarkGray,
        text: Color::White,
        muted: Color::Gray,
        accent: Color::Yellow,
        info: Color::Cyan,
        success: Color::Green,
        danger: Color::Red,
    };

    const PLAIN: Self = Self {
        bg: Color::Reset,
        surface: Color::Reset,
        surface_active: Color::Reset,
        text: Color::Reset,
        muted: Color::Reset,
        accent: Color::Reset,
        info: Color::Reset,
        success: Color::Reset,
        danger: Color::Reset,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UiPreferences {
    palette: Palette,
    unicode: bool,
    animate: bool,
}

impl UiPreferences {
    fn detect() -> Self {
        Self::from_values(
            env::var_os("NO_COLOR").is_some(),
            env::var("TERM").ok().as_deref(),
            env::var("COLORTERM").ok().as_deref(),
            env::var("LC_ALL")
                .or_else(|_| env::var("LC_CTYPE"))
                .or_else(|_| env::var("LANG"))
                .ok()
                .as_deref(),
            env::var_os("CACHEFERRET_ASCII").is_some(),
            env::var_os("CACHEFERRET_REDUCE_MOTION").is_some(),
        )
    }

    fn from_values(
        no_color: bool,
        term: Option<&str>,
        colorterm: Option<&str>,
        locale: Option<&str>,
        force_ascii: bool,
        reduce_motion: bool,
    ) -> Self {
        let dumb = term.is_some_and(|value| value.eq_ignore_ascii_case("dumb"));
        let truecolor = colorterm.is_some_and(|value| {
            value.eq_ignore_ascii_case("truecolor") || value.eq_ignore_ascii_case("24bit")
        }) || term.is_some_and(|value| {
            let value = value.to_ascii_lowercase();
            value.contains("truecolor") || value.contains("24bit")
        });
        let ansi256 = term.is_some_and(|value| value.to_ascii_lowercase().contains("256color"));
        let utf8 = locale.is_none_or(|value| {
            let value = value.to_ascii_lowercase();
            value.contains("utf-8") || value.contains("utf8")
        });
        Self {
            palette: if no_color || dumb {
                Palette::PLAIN
            } else if truecolor {
                Palette::TRUECOLOR
            } else if ansi256 {
                Palette::ANSI256
            } else {
                Palette::ANSI16
            },
            unicode: !force_ascii && !dumb && utf8,
            animate: !reduce_motion && !dumb,
        }
    }

    #[cfg(test)]
    const fn rich() -> Self {
        Self {
            palette: Palette::TRUECOLOR,
            unicode: true,
            animate: true,
        }
    }

    fn separator(self) -> &'static str {
        if self.unicode { " · " } else { " | " }
    }

    fn border(self) -> border::Set<'static> {
        if self.unicode {
            border::ROUNDED
        } else {
            ASCII_BORDER
        }
    }

    /// Marks a selected row, unlike any mark for a row that cannot be selected.
    fn selected_marker(self) -> &'static str {
        if self.unicode { "✓" } else { "+" }
    }
}

const ASCII_BORDER: border::Set<'static> = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

#[derive(Debug, Clone)]
pub struct Options {
    pub roots: Vec<PathBuf>,
    pub scope: ScopeFilter,
    pub kinds: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Scanning,
    Ready,
    Reviewing,
    Confirming,
    Cleaning,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewScope {
    All,
    Project,
    Global,
}

impl ViewScope {
    /// The view that shows everything a scan of `scope` finds.
    fn of(scope: ScopeFilter) -> Self {
        match scope {
            ScopeFilter::All => Self::All,
            ScopeFilter::Project => Self::Project,
            ScopeFilter::Global => Self::Global,
        }
    }

    fn next(self) -> Self {
        match self {
            Self::All => Self::Project,
            Self::Project => Self::Global,
            Self::Global => Self::All,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Project => "Project",
            Self::Global => "Global",
        }
    }

    fn includes(self, scope: CacheScope) -> bool {
        matches!(self, Self::All)
            || matches!((self, scope), (Self::Project, CacheScope::Project))
            || matches!((self, scope), (Self::Global, CacheScope::Global))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortOrder {
    Size,
    Age,
    Name,
}

impl SortOrder {
    fn next(self) -> Self {
        match self {
            Self::Size => Self::Age,
            Self::Age => Self::Name,
            Self::Name => Self::Size,
        }
    }

    fn label(self, unicode: bool) -> &'static str {
        match (self, unicode) {
            (Self::Size, true) => "Size ↓",
            (Self::Age, true) => "Age ↓",
            (Self::Name, true) => "Name ↑",
            (Self::Size, false) => "Size desc",
            (Self::Age, false) => "Age desc",
            (Self::Name, false) => "Name asc",
        }
    }
}

enum WorkerMessage {
    ScanDiscovered(DiscoveredCache),
    ScanMeasured(CacheCandidate),
    ScanSkipped(PathBuf),
    ScanWarning(String),
    ScanFinished(Result<ScanReport, Error>),
    NativeInspected(NativeReport),
    Review {
        candidates: Vec<CacheCandidate>,
        native: Option<Result<NativeResource, NativeDiagnostic>>,
        confirmed: bool,
    },
    Clean {
        filesystem: CleanReport,
        native: Box<Option<Result<NativeCleanReport, NativeDiagnostic>>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FocusKey {
    Path(PathBuf),
    Native(String),
}

struct App {
    options: Options,
    phase: Phase,
    candidates: Vec<CacheCandidate>,
    measuring: Vec<DiscoveredCache>,
    remembered: HashMap<PathBuf, RememberedCache>,
    visible: Vec<usize>,
    visible_measuring: Vec<usize>,
    native_resources: Vec<NativeResource>,
    native_inspecting: bool,
    native_status: Option<String>,
    visible_native: Vec<usize>,
    warnings: Vec<String>,
    /// First row shown while the warnings are open.
    open_warning: Option<usize>,
    /// Sizes of the listed caches, brought up to date for each frame.
    totals: Breakdown,
    scan_discovered: usize,
    scan_pending_paths: HashSet<PathBuf>,
    scan_measured_paths: HashSet<PathBuf>,
    refreshing: bool,
    scan_active: bool,
    removed_during_scan: HashSet<PathBuf>,
    cursor: usize,
    focus_user_owned: bool,
    query: String,
    editing_filter: bool,
    view_scope: ViewScope,
    sort: SortOrder,
    selected: HashSet<PathBuf>,
    selected_native: HashSet<String>,
    show_help: bool,
    scan_started: Instant,
    pending_delete: Vec<CacheCandidate>,
    pending_native: Option<NativeResource>,
    deleting: Vec<PathBuf>,
    deleting_native: bool,
    error: Option<String>,
    toast: Option<(String, Instant)>,
    should_quit: bool,
    ui: UiPreferences,
}

impl App {
    fn new(options: Options) -> Self {
        let remembered = snapshot::load(&options);
        Self::with_ui_and_remembered(options, UiPreferences::detect(), remembered)
    }

    #[cfg(test)]
    fn with_ui(options: Options, ui: UiPreferences) -> Self {
        Self::with_ui_and_remembered(options, ui, Vec::new())
    }

    fn with_ui_and_remembered(
        options: Options,
        ui: UiPreferences,
        remembered: Vec<RememberedCache>,
    ) -> Self {
        let measuring = remembered
            .iter()
            .map(RememberedCache::discovered)
            .collect::<Vec<_>>();
        let remembered = remembered
            .into_iter()
            .map(|cache| (cache.path.clone(), cache))
            .collect::<HashMap<_, _>>();
        let mut app = Self {
            view_scope: ViewScope::of(options.scope),
            options,
            phase: Phase::Scanning,
            candidates: Vec::new(),
            measuring,
            remembered,
            visible: Vec::new(),
            visible_measuring: Vec::new(),
            native_resources: Vec::new(),
            native_inspecting: false,
            native_status: None,
            visible_native: Vec::new(),
            warnings: Vec::new(),
            scan_discovered: 0,
            scan_pending_paths: HashSet::new(),
            scan_measured_paths: HashSet::new(),
            refreshing: false,
            scan_active: false,
            removed_during_scan: HashSet::new(),
            cursor: 0,
            focus_user_owned: false,
            query: String::new(),
            editing_filter: false,
            sort: SortOrder::Size,
            selected: HashSet::new(),
            selected_native: HashSet::new(),
            show_help: false,
            open_warning: None,
            totals: Breakdown::default(),
            scan_started: Instant::now(),
            pending_delete: Vec::new(),
            pending_native: None,
            deleting: Vec::new(),
            deleting_native: false,
            error: None,
            toast: None,
            should_quit: false,
            ui,
        };
        app.rebuild_visible();
        app
    }

    fn rebuild_visible(&mut self) {
        let query = self.query.to_ascii_lowercase();
        let mut indices: Vec<usize> = self
            .candidates
            .iter()
            .enumerate()
            .filter(|(_, candidate)| self.view_scope.includes(candidate.scope))
            .filter(|(_, candidate)| {
                query.is_empty()
                    || candidate.kind.to_ascii_lowercase().contains(&query)
                    || candidate.ecosystem.to_ascii_lowercase().contains(&query)
                    || candidate
                        .label
                        .as_ref()
                        .is_some_and(|label| label.to_ascii_lowercase().contains(&query))
                    || candidate
                        .path
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .contains(&query)
            })
            .map(|(index, _)| index)
            .collect();
        match self.sort {
            SortOrder::Size => indices.sort_by(|left, right| {
                self.candidates[*right]
                    .bytes
                    .cmp(&self.candidates[*left].bytes)
                    .then_with(|| {
                        self.candidates[*left]
                            .path
                            .cmp(&self.candidates[*right].path)
                    })
            }),
            SortOrder::Age => indices.sort_by(|left, right| {
                self.candidates[*right]
                    .age_days
                    .unwrap_or(0)
                    .cmp(&self.candidates[*left].age_days.unwrap_or(0))
                    .then_with(|| {
                        self.candidates[*left]
                            .path
                            .cmp(&self.candidates[*right].path)
                    })
            }),
            SortOrder::Name => indices.sort_by(|left, right| {
                self.candidates[*left]
                    .path
                    .cmp(&self.candidates[*right].path)
            }),
        }
        self.visible = indices;
        self.visible_measuring = self
            .measuring
            .iter()
            .enumerate()
            .filter(|(_, cache)| self.discovery_is_visible(cache))
            .map(|(index, _)| index)
            .collect();
        self.visible_native = self
            .native_resources
            .iter()
            .enumerate()
            .filter(|(_, resource)| self.native_is_visible(resource))
            .map(|(index, _)| index)
            .collect();
        match self.sort {
            SortOrder::Name => self.visible_native.sort_by(|left, right| {
                self.native_resources[*left]
                    .label
                    .cmp(&self.native_resources[*right].label)
            }),
            SortOrder::Size | SortOrder::Age => self.visible_native.sort_by(|left, right| {
                self.native_resources[*right]
                    .reclaimable_bytes
                    .cmp(&self.native_resources[*left].reclaimable_bytes)
                    .then_with(|| {
                        self.native_resources[*left]
                            .label
                            .cmp(&self.native_resources[*right].label)
                    })
            }),
        }
        self.cursor = self.cursor.min(self.visible_len().saturating_sub(1));
    }

    fn focused_key(&self) -> Option<FocusKey> {
        if let Some(index) = self.focused_index() {
            return Some(FocusKey::Path(self.candidates[index].path.clone()));
        }
        if let Some(index) = self.focused_measuring_index() {
            return Some(FocusKey::Path(self.measuring[index].path.clone()));
        }
        self.focused_native_index()
            .map(|index| FocusKey::Native(self.native_resources[index].kind.clone()))
    }

    fn focused_path(&self) -> Option<PathBuf> {
        match self.focused_key() {
            Some(FocusKey::Path(path)) => Some(path),
            _ => None,
        }
    }

    fn rebuild_visible_preserving(&mut self, focused: Option<&FocusKey>) {
        self.rebuild_visible();
        if !self.focus_user_owned {
            self.cursor = 0;
            return;
        }
        if let Some(FocusKey::Path(path)) = focused
            && let Some(position) = self
                .visible
                .iter()
                .position(|index| self.candidates[*index].path == *path)
        {
            self.cursor = position;
            return;
        }
        if let Some(FocusKey::Path(path)) = focused
            && let Some(position) = self
                .visible_measuring
                .iter()
                .position(|index| self.measuring[*index].path == *path)
        {
            self.cursor = self.visible.len() + position;
            return;
        }
        if let Some(FocusKey::Native(kind)) = focused
            && let Some(position) = self
                .visible_native
                .iter()
                .position(|index| self.native_resources[*index].kind == *kind)
        {
            self.cursor = self.visible.len() + self.visible_measuring.len() + position;
        }
    }

    fn discovery_is_visible(&self, cache: &DiscoveredCache) -> bool {
        if !self.view_scope.includes(cache.scope) {
            return false;
        }
        let query = self.query.to_ascii_lowercase();
        query.is_empty()
            || cache.kind.to_ascii_lowercase().contains(&query)
            || cache.ecosystem.to_ascii_lowercase().contains(&query)
            || cache
                .path
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains(&query)
    }

    fn visible_measurements(&self) -> impl Iterator<Item = &DiscoveredCache> {
        self.visible_measuring
            .iter()
            .map(|index| &self.measuring[*index])
    }

    fn visible_native_resources(&self) -> impl Iterator<Item = &NativeResource> {
        self.visible_native
            .iter()
            .map(|index| &self.native_resources[*index])
    }

    fn native_is_visible(&self, resource: &NativeResource) -> bool {
        if self.view_scope == ViewScope::Project {
            return false;
        }
        let query = self.query.to_ascii_lowercase();
        query.is_empty()
            || resource.provider.to_ascii_lowercase().contains(&query)
            || resource.kind.to_ascii_lowercase().contains(&query)
            || resource.label.to_ascii_lowercase().contains(&query)
    }

    fn visible_len(&self) -> usize {
        self.visible.len() + self.visible_measuring.len() + self.visible_native.len()
    }

    fn scan_pending(&self) -> usize {
        self.scan_pending_paths.len()
    }

    fn focused_index(&self) -> Option<usize> {
        self.visible.get(self.cursor).copied()
    }

    fn focused_measuring_index(&self) -> Option<usize> {
        self.cursor
            .checked_sub(self.visible.len())
            .and_then(|position| self.visible_measuring.get(position))
            .copied()
    }

    fn focused_native_index(&self) -> Option<usize> {
        self.cursor
            .checked_sub(self.visible.len() + self.visible_measuring.len())
            .and_then(|position| self.visible_native.get(position))
            .copied()
    }

    fn move_cursor(&mut self, amount: isize) {
        self.focus_user_owned = true;
        let last = self.visible_len().saturating_sub(1);
        self.cursor = if amount.is_negative() {
            self.cursor.saturating_sub(amount.unsigned_abs())
        } else {
            self.cursor.saturating_add(amount as usize).min(last)
        };
    }

    fn selected_candidates(&self) -> Vec<CacheCandidate> {
        self.candidates
            .iter()
            .filter(|candidate| self.selected.contains(&candidate.path))
            .cloned()
            .collect()
    }

    /// What deleting the selection acts on. A cache inside another selected one
    /// goes with it.
    fn selected_targets(&self) -> Vec<&CacheCandidate> {
        outermost(
            self.candidates
                .iter()
                .filter(|candidate| self.selected.contains(&candidate.path)),
        )
    }

    fn selected_bytes(&self) -> u64 {
        let filesystem: u64 = self
            .selected_targets()
            .into_iter()
            .map(|candidate| candidate.bytes)
            .sum();
        let native: u64 = self
            .native_resources
            .iter()
            .filter(|resource| self.selected_native.contains(&resource.kind))
            .map(|resource| resource.reclaimable_bytes)
            .sum();
        filesystem.saturating_add(native)
    }

    fn selected_count(&self) -> usize {
        self.selected_targets().len() + self.selected_native.len()
    }

    /// Show the next scope. A scan limited to one scope has no other to show.
    fn cycle_scope(&mut self) {
        let only = match self.options.scope {
            ScopeFilter::All => {
                self.focus_user_owned = true;
                self.view_scope = self.view_scope.next();
                self.cursor = 0;
                self.rebuild_visible();
                return;
            }
            ScopeFilter::Project => "project",
            ScopeFilter::Global => "global",
        };
        self.toast = Some((format!("Only {only} caches were scanned"), Instant::now()));
    }

    /// What `d` does to the selection, or else to the focused item.
    fn removal_verb(&self) -> &'static str {
        if self.selected_count() > 0 {
            removal_verb(!self.selected.is_empty(), !self.selected_native.is_empty())
        } else {
            let native = self.focused_native_index().is_some();
            removal_verb(!native, native)
        }
    }

    /// The `d` key with what it does, counting a selection that covers more
    /// than the focused item.
    fn removal_hint(&self) -> String {
        let count = self.selected_count();
        let focused_is_selected = self
            .focused_index()
            .is_some_and(|index| self.selected.contains(&self.candidates[index].path))
            || self.focused_native_index().is_some_and(|index| {
                self.selected_native
                    .contains(&self.native_resources[index].kind)
            });
        let verb = self.removal_verb();
        if count == 0 || (count == 1 && focused_is_selected) {
            format!("d {verb}")
        } else {
            format!("d {verb} {count}")
        }
    }

    fn selected_native_resource(&self) -> Option<NativeResource> {
        self.native_resources
            .iter()
            .find(|resource| self.selected_native.contains(&resource.kind))
            .cloned()
    }

    fn toggle_focused_selection(&mut self) {
        if let Some(index) = self.focused_native_index() {
            let resource = &self.native_resources[index];
            if !resource.cleanable {
                self.toast = Some((inspection_only_message(resource).to_owned(), Instant::now()));
                return;
            }
            if !self.selected_native.remove(&resource.kind) {
                self.selected_native.insert(resource.kind.clone());
            }
            self.move_cursor(1);
            return;
        }
        let Some(index) = self.focused_index() else {
            return;
        };
        let candidate = &self.candidates[index];
        if !candidate.cleanable {
            self.toast = Some((scan_only_message(candidate), Instant::now()));
            return;
        }
        if !self.selected.remove(&candidate.path) {
            self.selected.insert(candidate.path.clone());
        }
        self.move_cursor(1);
    }

    fn candidate_is_current(&self, candidate: &CacheCandidate) -> bool {
        !self.refreshing || self.scan_measured_paths.contains(&candidate.path)
    }

    /// Whether `Space` and `d` can act on the focused row.
    fn focused_is_selectable(&self) -> bool {
        self.focused_index().is_some_and(|index| {
            let candidate = &self.candidates[index];
            candidate.cleanable && self.candidate_is_current(candidate)
        }) || self
            .focused_native_index()
            .is_some_and(|index| self.native_resources[index].cleanable)
    }

    fn browsing_phase(&self) -> Phase {
        if self.scan_active {
            Phase::Scanning
        } else {
            Phase::Ready
        }
    }

    fn toggle_scanning_selection(&mut self) {
        self.focus_user_owned = true;
        if self.focused_native_index().is_some() {
            self.toggle_focused_selection();
            return;
        }
        if self.focused_measuring_index().is_some() {
            self.toast = Some((
                "Wait for this cache to finish sizing before selecting it".to_owned(),
                Instant::now(),
            ));
            return;
        }
        let Some(path) = self.focused_path() else {
            return;
        };
        if self.refreshing && !self.scan_measured_paths.contains(&path) {
            self.toast = Some((
                "Waiting for this cache to be remeasured".to_owned(),
                Instant::now(),
            ));
            return;
        }
        self.toggle_focused_selection();
    }

    fn toggle_visible_selection(&mut self) {
        self.focus_user_owned = true;
        let visible: Vec<PathBuf> = self
            .visible
            .iter()
            .map(|index| &self.candidates[*index])
            .filter(|candidate| candidate.cleanable && self.candidate_is_current(candidate))
            .map(|candidate| candidate.path.clone())
            .collect();
        let visible_native: Vec<String> = self
            .visible_native
            .iter()
            .map(|index| &self.native_resources[*index])
            .filter(|resource| resource.cleanable)
            .map(|resource| resource.kind.clone())
            .collect();
        if visible.is_empty() && visible_native.is_empty() {
            self.toast = Some((
                "No deletable caches in this view".to_owned(),
                Instant::now(),
            ));
            return;
        }
        let all_selected = visible.iter().all(|path| self.selected.contains(path))
            && visible_native
                .iter()
                .all(|kind| self.selected_native.contains(kind));
        if all_selected {
            for path in visible {
                self.selected.remove(&path);
            }
            for kind in visible_native {
                self.selected_native.remove(&kind);
            }
        } else {
            self.selected.extend(visible);
            self.selected_native.extend(visible_native);
        }
    }

    fn begin_scan(&mut self, tx: &Sender<WorkerMessage>) {
        let focused = self.focused_key();
        self.phase = Phase::Scanning;
        self.scan_active = true;
        self.removed_during_scan.clear();
        self.scan_started = Instant::now();
        self.refreshing = !self.candidates.is_empty() || !self.remembered.is_empty();
        if !self.candidates.is_empty() {
            self.measuring.clear();
            self.remembered.clear();
        }
        let mut priorities = self
            .candidates
            .iter()
            .map(|candidate| (candidate.bytes, candidate.path.clone()))
            .chain(
                self.remembered
                    .values()
                    .map(|candidate| (candidate.bytes, candidate.path.clone())),
            )
            .collect::<Vec<_>>();
        priorities.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
        priorities.dedup_by(|left, right| left.1 == right.1);
        let priority_paths = priorities
            .into_iter()
            .map(|(_, path)| path)
            .collect::<Vec<_>>();
        self.scan_pending_paths = priority_paths.iter().cloned().collect();
        self.scan_discovered = self.scan_pending_paths.len();
        self.scan_measured_paths.clear();
        self.warnings.clear();
        self.selected.clear();
        self.selected_native.clear();
        self.pending_delete.clear();
        self.pending_native = None;
        self.deleting.clear();
        self.deleting_native = false;
        self.error = None;
        self.toast = None;
        self.rebuild_visible_preserving(focused.as_ref());
        self.begin_native_inspection(tx);
        if !self.options.kinds.is_empty() || self.options.scope == ScopeFilter::Project {
            self.native_resources.clear();
            self.visible_native.clear();
        }
        let options = self.options.clone();
        let scan_options = self.options.clone();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let result = discover_with_progress_prioritized(
                &DiscoveryOptions {
                    roots: options.roots,
                    scope: options.scope,
                    kinds: options.kinds,
                    protect_days: 0,
                },
                &priority_paths,
                move |event| {
                    let message = match event {
                        DiscoveryEvent::Discovered(cache) => WorkerMessage::ScanDiscovered(cache),
                        DiscoveryEvent::Measured(cache) => WorkerMessage::ScanMeasured(*cache),
                        DiscoveryEvent::Skipped { path } => WorkerMessage::ScanSkipped(path),
                        DiscoveryEvent::Warning(warning) => WorkerMessage::ScanWarning(warning),
                    };
                    let _ = progress_tx.send(message);
                },
            );
            if let Ok(report) = &result {
                snapshot::save(&scan_options, report);
            }
            let _ = tx.send(WorkerMessage::ScanFinished(result));
        });
    }

    fn begin_native_inspection(&mut self, tx: &Sender<WorkerMessage>) {
        if self.native_inspecting
            || !self.options.kinds.is_empty()
            || self.options.scope == ScopeFilter::Project
        {
            return;
        }
        self.native_inspecting = true;
        self.native_status = None;
        let tx = tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(WorkerMessage::NativeInspected(inspect_docker()));
        });
    }

    fn handle_worker(&mut self, message: WorkerMessage, tx: &Sender<WorkerMessage>) {
        match message {
            WorkerMessage::ScanDiscovered(cache) => {
                if is_within(&cache.path, &self.removed_during_scan) {
                    return;
                }
                let focused = self.focused_key();
                if self.scan_pending_paths.insert(cache.path.clone()) {
                    self.scan_discovered += 1;
                }
                if !self
                    .candidates
                    .iter()
                    .any(|candidate| candidate.path == cache.path)
                    && !self
                        .measuring
                        .iter()
                        .any(|pending| pending.path == cache.path)
                {
                    self.measuring.push(cache);
                    self.rebuild_visible_preserving(focused.as_ref());
                }
            }
            WorkerMessage::ScanMeasured(candidate) => {
                if is_within(&candidate.path, &self.removed_during_scan) {
                    return;
                }
                let focused = self.focused_key();
                self.scan_pending_paths.remove(&candidate.path);
                self.scan_measured_paths.insert(candidate.path.clone());
                self.remembered.remove(&candidate.path);
                self.measuring
                    .retain(|pending| pending.path != candidate.path);
                // A rescan can find that a selected cache is now in use.
                if !candidate.cleanable {
                    self.selected.remove(&candidate.path);
                }
                if let Some(current) = self
                    .candidates
                    .iter_mut()
                    .find(|current| current.path == candidate.path)
                {
                    *current = candidate;
                } else {
                    self.candidates.push(candidate);
                }
                self.rebuild_visible_preserving(focused.as_ref());
            }
            WorkerMessage::ScanSkipped(path) => {
                let focused = self.focused_key();
                self.scan_pending_paths.remove(&path);
                self.remembered.remove(&path);
                self.measuring.retain(|pending| pending.path != path);
                self.rebuild_visible_preserving(focused.as_ref());
            }
            WorkerMessage::ScanWarning(warning) => self.warnings.push(warning),
            WorkerMessage::ScanFinished(Ok(report)) => {
                let focused = self.focused_key();
                self.scan_active = false;
                self.candidates = report
                    .candidates
                    .into_iter()
                    .filter(|candidate| !is_within(&candidate.path, &self.removed_during_scan))
                    .collect();
                self.measuring.clear();
                self.remembered.clear();
                self.scan_pending_paths.clear();
                self.warnings = report.warnings;
                if self.phase == Phase::Scanning {
                    self.phase = Phase::Ready;
                }
                self.selected.retain(|path| {
                    self.candidates
                        .iter()
                        .any(|candidate| candidate.path == *path && candidate.cleanable)
                });
                self.rebuild_visible_preserving(focused.as_ref());
                if self.phase == Phase::Ready
                    && self.candidates.is_empty()
                    && self.native_resources.is_empty()
                    && !self.native_inspecting
                {
                    self.toast = Some((
                        "No caches found; your disk is already tidy".to_owned(),
                        Instant::now(),
                    ));
                }
                self.refreshing = false;
            }
            WorkerMessage::ScanFinished(Err(error)) => {
                let focused = self.focused_key();
                self.scan_active = false;
                self.error = Some(error.to_string());
                self.measuring.clear();
                self.remembered.clear();
                self.scan_pending_paths.clear();
                if self.phase == Phase::Scanning {
                    self.phase = if self.candidates.is_empty() && self.native_resources.is_empty() {
                        Phase::Failed
                    } else {
                        Phase::Ready
                    };
                }
                if self.phase == Phase::Ready {
                    self.toast = Some((
                        if self.refreshing {
                            format!("Refresh failed, showing previous results · {error}")
                        } else {
                            format!("Scan stopped early, showing partial results · {error}")
                        },
                        Instant::now(),
                    ));
                }
                self.refreshing = false;
                self.rebuild_visible_preserving(focused.as_ref());
            }
            WorkerMessage::NativeInspected(report) => {
                self.native_inspecting = false;
                self.native_status = report.diagnostics.first().map(|diagnostic| {
                    if diagnostic.kind == "timeout" {
                        "Docker inspection timed out; r retry".to_owned()
                    } else if !report.available && diagnostic.message.starts_with("Docker") {
                        diagnostic.message.clone()
                    } else if !report.available {
                        format!("Docker: {}", diagnostic.message)
                    } else {
                        "Some Docker storage could not be read; r retry".to_owned()
                    }
                });
                let focused = self.focused_key();
                self.native_resources = report.resources;
                self.selected_native.retain(|kind| {
                    self.native_resources
                        .iter()
                        .any(|resource| resource.kind == *kind && resource.cleanable)
                });
                self.rebuild_visible_preserving(focused.as_ref());
                if !self.native_resources.is_empty() && self.phase == Phase::Failed {
                    self.phase = Phase::Ready;
                    self.toast = Some((
                        format!(
                            "Filesystem scan failed, showing Docker storage · {}",
                            self.error.as_deref().unwrap_or("unknown scan error")
                        ),
                        Instant::now(),
                    ));
                } else if !self.native_resources.is_empty()
                    && self
                        .toast
                        .as_ref()
                        .is_some_and(|(message, _)| message.starts_with("No caches found"))
                {
                    self.toast = None;
                }
            }
            WorkerMessage::Review {
                candidates,
                native,
                confirmed,
            } => {
                let native = match native {
                    Some(Ok(resource)) => Some(resource),
                    Some(Err(diagnostic)) => {
                        self.phase = self.browsing_phase();
                        self.deleting.clear();
                        self.deleting_native = false;
                        self.toast = Some((
                            format!(
                                "Docker build cache changed; try again · {}",
                                diagnostic.message
                            ),
                            Instant::now(),
                        ));
                        return;
                    }
                    None => None,
                };
                if let Some(resource) = &native
                    && let Some(current) = self
                        .native_resources
                        .iter_mut()
                        .find(|current| current.kind == resource.kind)
                {
                    *current = resource.clone();
                }
                let native = native.and_then(|resource| {
                    if resource.reclaimable_bytes == 0 {
                        self.selected_native.remove(&resource.kind);
                        None
                    } else {
                        Some(resource)
                    }
                });
                self.rebuild_visible();
                if candidates.is_empty() && native.is_none() {
                    self.phase = self.browsing_phase();
                    self.deleting.clear();
                    self.deleting_native = false;
                    self.toast = Some((
                        "Docker build cache is already clean".to_owned(),
                        Instant::now(),
                    ));
                    return;
                }
                if confirmed || (native.is_none() && batch_risk_reasons(&candidates).is_empty()) {
                    self.delete_operation(candidates, native, tx);
                } else {
                    self.pending_delete = candidates;
                    self.pending_native = native;
                    self.phase = Phase::Confirming;
                }
            }
            WorkerMessage::Clean { filesystem, native } => {
                let native = *native;
                let cleaned: HashSet<PathBuf> = filesystem.cleaned_paths.iter().cloned().collect();
                self.removed_during_scan.extend(cleaned.iter().cloned());
                self.candidates
                    .retain(|candidate| !is_within(&candidate.path, &cleaned));
                self.measuring
                    .retain(|candidate| !is_within(&candidate.path, &cleaned));
                self.scan_pending_paths
                    .retain(|path| !is_within(path, &cleaned));
                self.remembered.retain(|path, _| !is_within(path, &cleaned));
                self.selected.retain(|path| !is_within(path, &cleaned));
                let native_message = match native {
                    Some(Ok(report)) => {
                        self.selected_native.remove(&report.kind);
                        if let Some(after) = report.after
                            && let Some(current) = self
                                .native_resources
                                .iter_mut()
                                .find(|resource| resource.kind == after.kind)
                        {
                            *current = after;
                        }
                        Some(if report.changed {
                            format!(
                                "Pruned Docker build cache · {} reported",
                                format_bytes(
                                    report
                                        .reported_reclaimed_bytes
                                        .unwrap_or(report.estimated_removed_bytes)
                                )
                            )
                        } else {
                            "Docker build cache is already clean".to_owned()
                        })
                    }
                    Some(Err(diagnostic)) => Some(format!(
                        "Docker build cache prune failed · {}",
                        diagnostic.message
                    )),
                    None => None,
                };
                self.deleting.clear();
                self.deleting_native = false;
                self.phase = self.browsing_phase();
                let message = match (filesystem.selected, native_message) {
                    (0, Some(native)) => native,
                    (_, Some(native)) => format!(
                        "{}{}{}",
                        cleanup_message(&filesystem),
                        self.ui.separator(),
                        native
                    ),
                    (_, None) => cleanup_message(&filesystem),
                };
                self.toast = Some((message, Instant::now()));
                self.rebuild_visible();
            }
        }
    }

    fn begin_delete(&mut self, tx: &Sender<WorkerMessage>) {
        self.focus_user_owned = true;
        let has_selection = !self.selected.is_empty() || !self.selected_native.is_empty();
        let mut native = if has_selection {
            self.selected_native_resource()
        } else {
            None
        };
        let candidates = if !has_selection {
            if let Some(index) = self.focused_native_index() {
                let resource = self.native_resources[index].clone();
                if !resource.cleanable {
                    self.toast = Some((
                        inspection_only_message(&resource).to_owned(),
                        Instant::now(),
                    ));
                    return;
                }
                native = Some(resource);
                Vec::new()
            } else {
                let Some(index) = self.focused_index() else {
                    let message = if self.focused_measuring_index().is_some() {
                        "Wait for this cache to finish sizing before deleting it"
                    } else {
                        "No deletable caches in this view"
                    };
                    self.toast = Some((message.to_owned(), Instant::now()));
                    return;
                };
                let candidate = self.candidates[index].clone();
                if !candidate.cleanable {
                    self.toast = Some((scan_only_message(&candidate), Instant::now()));
                    return;
                }
                vec![candidate]
            }
        } else {
            self.selected_candidates()
        };
        if candidates
            .iter()
            .any(|candidate| !self.candidate_is_current(candidate))
        {
            self.toast = Some((
                "Wait for selected caches to finish refreshing".to_owned(),
                Instant::now(),
            ));
            return;
        }
        if !candidates.is_empty() || native.is_some() {
            self.review_operation(candidates, native, false, tx);
        }
    }

    fn confirm_delete(&mut self, tx: &Sender<WorkerMessage>) {
        if self.pending_delete.is_empty() && self.pending_native.is_none() {
            self.phase = self.browsing_phase();
            return;
        }
        let candidates = std::mem::take(&mut self.pending_delete);
        let native = self.pending_native.take();
        self.review_operation(candidates, native, true, tx);
    }

    fn cancel_delete(&mut self) {
        self.pending_delete.clear();
        self.pending_native = None;
        self.deleting.clear();
        self.deleting_native = false;
        self.phase = self.browsing_phase();
    }

    fn review_operation(
        &mut self,
        candidates: Vec<CacheCandidate>,
        native: Option<NativeResource>,
        confirmed: bool,
        tx: &Sender<WorkerMessage>,
    ) {
        // Filesystem measurements already arrived with the visible rows. Only
        // Docker needs a provider refresh; the cleaner validates paths at removal.
        if native.is_none() {
            self.handle_worker(
                WorkerMessage::Review {
                    candidates,
                    native: None,
                    confirmed,
                },
                tx,
            );
            return;
        }
        self.phase = Phase::Reviewing;
        self.scan_started = Instant::now();
        self.deleting = outermost(&candidates)
            .into_iter()
            .map(|candidate| candidate.path.clone())
            .collect();
        self.deleting_native = native.is_some();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let native = native.map(|_| preview_docker_build_cache());
            let _ = tx.send(WorkerMessage::Review {
                candidates,
                native,
                confirmed,
            });
        });
    }

    fn delete_operation(
        &mut self,
        candidates: Vec<CacheCandidate>,
        native: Option<NativeResource>,
        tx: &Sender<WorkerMessage>,
    ) {
        self.phase = Phase::Cleaning;
        self.scan_started = Instant::now();
        self.deleting = outermost(&candidates)
            .into_iter()
            .map(|candidate| candidate.path.clone())
            .collect();
        self.deleting_native = native.is_some();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let filesystem = clean_candidates(&candidates, false);
            let native = native.map(|_| prune_docker_build_cache());
            let _ = tx.send(WorkerMessage::Clean {
                filesystem,
                native: Box::new(native),
            });
        });
    }
}

/// Whether `path` is one of `directories` or lies inside one.
fn is_within(path: &Path, directories: &HashSet<PathBuf>) -> bool {
    path.ancestors()
        .any(|ancestor| directories.contains(ancestor))
}

/// Why a scan-only cache can be neither selected nor deleted.
fn scan_only_message(candidate: &CacheCandidate) -> String {
    candidate.scan_only_reason.as_ref().map_or_else(
        || "Scan-only: it may hold data that cannot be rebuilt".to_owned(),
        |reason| format!("Kept: {reason}"),
    )
}

/// Unused tagged images are removed from the CLI, where the confirmation can
/// list every image; the toast says so instead of only refusing.
fn inspection_only_message(resource: &NativeResource) -> &'static str {
    if resource.kind == "docker-images" {
        "Run cacheferret docker clean --unused-images instead"
    } else {
        "This Docker resource is inspection-only"
    }
}

/// What removing storage is called: Docker prunes, files are deleted, and a
/// mix of both is cleaned.
fn removal_verb(files: bool, native: bool) -> &'static str {
    match (files, native) {
        (_, false) => "delete",
        (false, true) => "prune",
        (true, true) => "clean",
    }
}

fn risk_reasons(candidate: &CacheCandidate) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    match candidate.age_days {
        // A note means the entry is safe to remove however recently it was used.
        Some(days) if days < RECENT_DAYS && candidate.protection_note.is_none() => {
            reasons.push("recent")
        }
        None => reasons.push("unknown age"),
        _ => {}
    }
    if candidate.bytes >= LARGE_CACHE_BYTES {
        reasons.push("large");
    }
    if candidate.scope == CacheScope::Global {
        reasons.push("shared");
    }
    if candidate.network_restore {
        reasons.push("download restore");
    }
    reasons
}

fn batch_risk_reasons(candidates: &[CacheCandidate]) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    for candidate in candidates {
        for reason in risk_reasons(candidate) {
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        }
    }
    reasons
}

fn cleanup_message(report: &CleanReport) -> String {
    if report.cleaned > 0 {
        let deleted = if report.cleaned == 1 {
            "cache".to_owned()
        } else {
            format!("{} caches", report.cleaned)
        };
        let mut message = format!(
            "Deleted {deleted} · {} apparent · {} allocated",
            format_bytes(report.apparent_bytes_removed),
            format_bytes(report.allocated_bytes_removed_estimate)
        );
        append_observed_delta(&mut message, report);
        if !report.deferred_paths.is_empty() {
            message.push_str(" · removal not finished yet, size not counted");
        }
        if report.skipped > 0 {
            message.push_str(&format!(" · {} skipped", report.skipped));
        }
        message
    } else if let Some(skipped) = report.skipped_paths.first() {
        if report.skipped == 1 {
            format!("Could not delete cache · {}", skipped.reason)
        } else {
            format!("Could not delete {} caches", report.skipped)
        }
    } else {
        "Nothing was deleted".to_owned()
    }
}

fn append_observed_delta(message: &mut String, report: &CleanReport) {
    if let Some(delta) = report.observed_free_bytes_delta() {
        message.push_str(&format!(" · {} disk free net", format_signed_bytes(delta)));
    } else if report.filesystem_deltas.len() > 1 {
        message.push_str(&format!(
            " · {} filesystem deltas measured",
            report.filesystem_deltas.len()
        ));
    } else {
        message.push_str(" · disk-free change unavailable");
    }
}

struct TerminalSession {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalSession {
    fn enter() -> std::io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = std::io::stdout();
        if let Err(error) = execute!(stdout, EnterAlternateScreen, cursor::Hide) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        match Terminal::new(CrosstermBackend::new(stdout)) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(error) => {
                let mut stdout = std::io::stdout();
                let _ = execute!(stdout, LeaveAlternateScreen, cursor::Show);
                let _ = disable_raw_mode();
                Err(error)
            }
        }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            self.terminal.backend_mut(),
            LeaveAlternateScreen,
            cursor::Show
        );
        let _ = self.terminal.show_cursor();
    }
}

pub fn run(options: Options) -> Result<(), Error> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(Error::Usage {
            message: "the TUI needs an interactive terminal; use `cacheferret scan` for pipelines"
                .to_owned(),
        });
    }

    let mut session = TerminalSession::enter().map_err(terminal_error)?;
    let (tx, rx) = mpsc::channel();
    let mut app = App::new(options);
    app.begin_scan(&tx);
    let mut dirty = true;

    while !app.should_quit {
        dirty |= drain_worker(&rx, &mut app, &tx);
        if app
            .toast
            .as_ref()
            .is_some_and(|(_, shown_at)| shown_at.elapsed() >= Duration::from_secs(4))
        {
            app.toast = None;
            dirty = true;
        }
        let animating = app.ui.animate
            && matches!(
                app.phase,
                Phase::Scanning | Phase::Reviewing | Phase::Cleaning
            );
        if dirty || animating {
            session
                .terminal
                .draw(|frame| render(frame, &mut app))
                .map_err(terminal_error)?;
            dirty = false;
        }

        if event::poll(Duration::from_millis(80)).map_err(terminal_error)? {
            match event::read().map_err(terminal_error)? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    handle_key(&mut app, key, &tx);
                    dirty = true;
                }
                Event::Resize(_, _) => dirty = true,
                _ => {}
            }
        }
    }
    Ok(())
}

fn terminal_error(source: std::io::Error) -> Error {
    Error::Io {
        path: PathBuf::from("<terminal>"),
        source,
    }
}

fn drain_worker(rx: &Receiver<WorkerMessage>, app: &mut App, tx: &Sender<WorkerMessage>) -> bool {
    let mut changed = false;
    while let Ok(message) = rx.try_recv() {
        app.handle_worker(message, tx);
        changed = true;
    }
    changed
}

fn handle_key(app: &mut App, key: KeyEvent, tx: &Sender<WorkerMessage>) {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        if app.phase == Phase::Cleaning {
            app.toast = Some((
                "Deletion is in progress; wait for it to finish".to_owned(),
                Instant::now(),
            ));
        } else {
            app.should_quit = true;
        }
        return;
    }
    if app.editing_filter {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => app.editing_filter = false,
            KeyCode::Backspace => {
                app.query.pop();
                app.cursor = 0;
                app.rebuild_visible();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.query.clear();
                app.cursor = 0;
                app.rebuild_visible();
            }
            KeyCode::Char(character) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.query.push(character);
                app.cursor = 0;
                app.rebuild_visible();
            }
            _ => {}
        }
        return;
    }
    if app.show_help {
        if matches!(
            key.code,
            KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q')
        ) {
            app.show_help = false;
        }
        return;
    }
    if let Some(first) = app.open_warning {
        app.open_warning = match key.code {
            KeyCode::Esc | KeyCode::Char('w' | 'q') => None,
            KeyCode::Down | KeyCode::Char('j') => Some(first.saturating_add(1)),
            KeyCode::Up | KeyCode::Char('k') => Some(first.saturating_sub(1)),
            KeyCode::PageDown => Some(first.saturating_add(10)),
            KeyCode::PageUp => Some(first.saturating_sub(10)),
            _ => Some(first),
        };
        return;
    }
    match app.phase {
        Phase::Scanning => match key.code {
            KeyCode::Char('q') | KeyCode::Esc => app.should_quit = true,
            KeyCode::Char('?') => app.show_help = true,
            KeyCode::Char('w') => app.open_warning = Some(0),
            KeyCode::Char('/') => {
                app.focus_user_owned = true;
                app.editing_filter = true;
            }
            KeyCode::Down | KeyCode::Char('j') => app.move_cursor(1),
            KeyCode::Up | KeyCode::Char('k') => app.move_cursor(-1),
            KeyCode::PageDown => app.move_cursor(10),
            KeyCode::PageUp => app.move_cursor(-10),
            KeyCode::Home | KeyCode::Char('g') => {
                app.focus_user_owned = true;
                app.cursor = 0;
            }
            KeyCode::End | KeyCode::Char('G') => {
                app.focus_user_owned = true;
                app.cursor = app.visible_len().saturating_sub(1);
            }
            KeyCode::Tab => app.cycle_scope(),
            KeyCode::Char(' ') => app.toggle_scanning_selection(),
            KeyCode::Char('s') => {
                app.focus_user_owned = true;
                app.sort = app.sort.next();
                app.cursor = 0;
                app.rebuild_visible();
            }
            KeyCode::Char('a') => app.toggle_visible_selection(),
            KeyCode::Char('d') => app.begin_delete(tx),
            KeyCode::Char('r') => app.begin_native_inspection(tx),
            _ => {}
        },
        Phase::Confirming => match key.code {
            KeyCode::Char('y') | KeyCode::Char('d') | KeyCode::Enter => app.confirm_delete(tx),
            KeyCode::Char('n') | KeyCode::Esc => app.cancel_delete(),
            _ => {}
        },
        Phase::Reviewing | Phase::Cleaning => {}
        Phase::Failed => match key.code {
            KeyCode::Char('r') => app.begin_scan(tx),
            KeyCode::Char('q') | KeyCode::Esc => app.should_quit = true,
            _ => {}
        },
        Phase::Ready => match key.code {
            KeyCode::Char('q') => app.should_quit = true,
            KeyCode::Char('?') => app.show_help = true,
            KeyCode::Char('w') => app.open_warning = Some(0),
            KeyCode::Char('/') => {
                app.focus_user_owned = true;
                app.editing_filter = true;
            }
            KeyCode::Esc if !app.query.is_empty() => {
                app.focus_user_owned = true;
                app.query.clear();
                app.cursor = 0;
                app.rebuild_visible();
            }
            KeyCode::Down | KeyCode::Char('j') => app.move_cursor(1),
            KeyCode::Up | KeyCode::Char('k') => app.move_cursor(-1),
            KeyCode::PageDown => app.move_cursor(10),
            KeyCode::PageUp => app.move_cursor(-10),
            KeyCode::Home | KeyCode::Char('g') => {
                app.focus_user_owned = true;
                app.cursor = 0;
            }
            KeyCode::End | KeyCode::Char('G') => {
                app.focus_user_owned = true;
                app.cursor = app.visible_len().saturating_sub(1);
            }
            KeyCode::Tab => app.cycle_scope(),
            KeyCode::Char(' ') => app.toggle_focused_selection(),
            KeyCode::Char('a') => app.toggle_visible_selection(),
            KeyCode::Char('s') => {
                app.focus_user_owned = true;
                app.sort = app.sort.next();
                app.cursor = 0;
                app.rebuild_visible();
            }
            KeyCode::Char('d') => app.begin_delete(tx),
            KeyCode::Char('r') => app.begin_scan(tx),
            _ => {}
        },
    }
}

fn render(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let palette = app.ui.palette;
    frame.render_widget(
        Block::default().style(Style::default().bg(palette.bg).fg(palette.text)),
        area,
    );
    if area.width < 58 || area.height < 16 {
        render_too_small(frame, area, app.ui);
        return;
    }

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(2),
        ])
        .split(area);
    app.totals = breakdown(&app.candidates, RECENT_DAYS);
    render_header(frame, sections[0], app);
    match app.phase {
        Phase::Scanning
            if app.candidates.is_empty()
                && app.measuring.is_empty()
                && app.native_resources.is_empty() =>
        {
            render_busy(frame, sections[1], app, "Sniffing out rebuildable caches");
        }
        Phase::Reviewing => render_workspace(frame, sections[1], app),
        Phase::Failed => render_error(frame, sections[1], app),
        _ => render_workspace(frame, sections[1], app),
    }
    render_footer(frame, sections[2], app);

    if app.show_help {
        render_help(frame, area, app);
    } else if let Some(first) = app.open_warning {
        render_warnings(frame, area, app, first);
    } else if app.phase == Phase::Confirming {
        render_confirmation(frame, area, app);
    } else if app.phase == Phase::Reviewing {
        render_reviewing(frame, area, app);
    } else if app.phase == Phase::Cleaning {
        render_cleaning(frame, area, app);
    }
}

/// Header columns taken by everything but the status word and the summary.
const HEADER_PREFIX_WIDTH: usize = 23;

/// Join `(rank, text)` parts in their given order, leaving out the parts with
/// the highest rank until the line fits in `width` columns.
fn fit_parts(mut parts: Vec<(u8, String)>, separator: &str, width: usize) -> String {
    loop {
        let line = parts
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join(separator);
        if parts.len() <= 1 || line.chars().count() <= width {
            return line;
        }
        let least = parts
            .iter()
            .enumerate()
            .max_by_key(|(_, (rank, _))| *rank)
            .map_or(0, |(index, _)| index);
        parts.remove(least);
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let palette = app.ui.palette;
    let (status, status_color) = match app.phase {
        Phase::Scanning => ("SCANNING", palette.info),
        Phase::Reviewing => ("CHECKING", palette.info),
        Phase::Confirming => ("CONFIRM", palette.accent),
        Phase::Cleaning => ("CLEANING", palette.accent),
        Phase::Failed => ("SCAN FAILED", palette.danger),
        _ => ("READY", palette.success),
    };
    let native_reclaimable: u64 = app.native_resources.iter().fold(0_u64, |total, resource| {
        total.saturating_add(resource.reclaimable_bytes)
    });
    // A narrow header only has room to say that there are warnings.
    let narrow = area.width < 76;
    let summary = if app.phase == Phase::Scanning {
        if narrow {
            String::new()
        } else if app.refreshing {
            format!(
                "{} shown  {}  {} refreshed  {}  {} sizing",
                app.candidates.len() + app.measuring.len(),
                app.ui.separator().trim(),
                app.scan_measured_paths.len(),
                app.ui.separator().trim(),
                app.scan_pending()
            )
        } else if app.scan_discovered == 0 {
            "searching project roots".to_owned()
        } else {
            format!(
                "{} measured  {}  {} sizing  {}  {} apparent",
                app.scan_measured_paths.len(),
                app.ui.separator().trim(),
                app.scan_pending(),
                app.ui.separator().trim(),
                format_bytes(app.totals.total_bytes())
            )
        }
    } else {
        // Most useful first; what does not fit is left out from the end.
        let mut parts = vec![
            (2, format_count(app.candidates.len(), "cache", "caches")),
            (
                3,
                format!("{} apparent", format_bytes(app.totals.total_bytes())),
            ),
            (
                0,
                format!("{} cleanable", format_bytes(app.totals.cleanable_bytes)),
            ),
            (
                4,
                format!("{} recent", format_bytes(app.totals.protected_bytes)),
            ),
            (
                5,
                format!("{} scan-only", format_bytes(app.totals.scan_only_bytes)),
            ),
        ];
        if !app.native_resources.is_empty() {
            parts.push((
                6,
                format!("Docker {} reclaimable", format_bytes(native_reclaimable)),
            ));
        }
        if !app.warnings.is_empty() {
            let count = format_count(app.warnings.len(), "warning", "warnings");
            parts.push((1, format!("{count} (w)")));
        }
        if narrow {
            parts.retain(|(rank, _)| *rank == 1);
        }
        fit_parts(
            parts,
            &format!("  {}  ", app.ui.separator().trim()),
            (area.width as usize).saturating_sub(HEADER_PREFIX_WIDTH + status.len()),
        )
    };
    let brand_marker = if app.ui.unicode { "  ◉ " } else { "  o " };
    let status_marker = if app.ui.unicode { "●" } else { "*" };
    let line = Line::from(vec![
        Span::styled(brand_marker, Style::default().fg(palette.info)),
        Span::styled(
            "CACHE",
            Style::default()
                .fg(palette.text)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "FERRET",
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("   "),
        Span::styled(
            format!("{status_marker} {status}"),
            Style::default()
                .fg(status_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("   "),
        Span::styled(summary, Style::default().fg(palette.muted)),
    ]);
    frame.render_widget(
        Paragraph::new(line).block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_set(app.ui.border())
                .border_style(Style::default().fg(palette.surface_active))
                .style(Style::default().bg(palette.bg)),
        ),
        area,
    );
}

fn render_workspace(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.width >= 104 {
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(68), Constraint::Percentage(32)])
            .split(area);
        render_table(frame, columns[0], app);
        render_details(frame, columns[1], app);
    } else if area.height >= 18 {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(10), Constraint::Length(8)])
            .split(area);
        render_table(frame, rows[0], app);
        render_details(frame, rows[1], app);
    } else {
        render_table(frame, area, app);
    }
}

/// The columns that fit the table. AGE and SCOPE, which the details pane also
/// shows, are left out of narrow tables.
struct TableColumns {
    kind: u16,
    age: bool,
    scope: bool,
    location: u16,
    ui: UiPreferences,
}

impl TableColumns {
    const MARKER: u16 = 2;
    /// The longest size, "~1023.9 MiB".
    const SIZE: u16 = 11;
    const ROOMY_LOCATION: u16 = 36;
    const AGE: u16 = 8;
    const SCOPE: u16 = 9;

    fn for_width(width: u16, longest_kind: usize, ui: UiPreferences) -> Self {
        let (kind, age, scope) = match width {
            0..76 => (14, false, false),
            76..96 => (19, true, false),
            _ => (19, true, true),
        };
        let mut columns = Self {
            kind,
            age,
            scope,
            location: 0,
            ui,
        };
        // Two borders, the highlight symbol, and one space between columns.
        let used = 4 + columns.widths().len() as u16 - 1
            + Self::MARKER
            + Self::SIZE
            + kind
            + if age { Self::AGE } else { 0 }
            + if scope { Self::SCOPE } else { 0 };
        columns.location = width.saturating_sub(used);
        // A long kind takes only the space that a location can spare.
        let missing = u16::try_from(longest_kind)
            .unwrap_or(u16::MAX)
            .saturating_sub(kind);
        let extra = missing.min(columns.location.saturating_sub(Self::ROOMY_LOCATION));
        columns.kind += extra;
        columns.location -= extra;
        columns
    }

    fn headers(&self) -> Vec<&'static str> {
        self.fitting("", "ESTIMATE", "KIND", "AGE", "SCOPE", "LOCATION")
    }

    fn widths(&self) -> Vec<Constraint> {
        self.fitting(
            Constraint::Length(Self::MARKER),
            Constraint::Length(Self::SIZE),
            Constraint::Length(self.kind),
            Constraint::Length(Self::AGE),
            Constraint::Length(Self::SCOPE),
            Constraint::Min(0),
        )
    }

    /// The cells of one row. Text that does not fit loses its middle, because
    /// the end of a path says the most.
    fn cells(
        &self,
        marker: Cell<'static>,
        size: Cell<'static>,
        kind: &str,
        age: String,
        scope: &'static str,
        location: &str,
    ) -> Vec<Cell<'static>> {
        let muted = Style::default().fg(self.ui.palette.muted);
        self.fitting(
            marker,
            size,
            Cell::from(truncate_middle(kind, self.kind as usize, self.ui.unicode)),
            Cell::from(age).style(muted),
            Cell::from(scope).style(muted),
            Cell::from(truncate_middle(
                location,
                self.location as usize,
                self.ui.unicode,
            )),
        )
    }

    fn fitting<T>(&self, marker: T, size: T, kind: T, age: T, scope: T, location: T) -> Vec<T> {
        let mut columns = vec![marker, size, kind];
        columns.extend(self.age.then_some(age));
        columns.extend(self.scope.then_some(scope));
        columns.push(location);
        columns
    }
}

fn render_table(frame: &mut Frame, area: Rect, app: &mut App) {
    let palette = app.ui.palette;
    let indices = &app.visible;
    let longest_kind = indices
        .iter()
        .map(|index| app.candidates[*index].kind.len())
        .chain(app.visible_measurements().map(|cache| cache.kind.len()))
        .chain(
            app.visible_native_resources()
                .map(|native| native.kind.len()),
        )
        .max()
        .unwrap_or(0);
    let columns = TableColumns::for_width(area.width, longest_kind, app.ui);
    let mut rows: Vec<Row> = indices
        .iter()
        .map(|index| {
            let candidate = &app.candidates[*index];
            let is_selected = app.selected.contains(&candidate.path);
            let current = app.candidate_is_current(candidate);
            let marker = if is_selected {
                Span::styled(
                    app.ui.selected_marker(),
                    Style::default()
                        .fg(palette.success)
                        .add_modifier(Modifier::BOLD),
                )
            } else if !current {
                Span::styled(progress_glyph(app), Style::default().fg(palette.info))
            } else if candidate.cleanable {
                Span::raw(" ")
            } else {
                Span::styled(
                    if app.ui.unicode { "×" } else { "x" },
                    Style::default().fg(palette.muted),
                )
            };
            let age = candidate.age_days.map_or_else(
                || "unknown".to_owned(),
                |days| format!("{}{days}d", if current { "" } else { "~" }),
            );
            let scope = candidate.scope.as_str();
            let row_style = if !current {
                Style::default().fg(palette.muted)
            } else if is_selected {
                Style::default()
                    .fg(palette.text)
                    .add_modifier(Modifier::BOLD)
            } else if !candidate.cleanable {
                Style::default().fg(palette.muted)
            } else {
                Style::default().fg(palette.text)
            };
            let size = Cell::from(format!(
                "{}{}",
                if current { "" } else { "~" },
                format_bytes(candidate.bytes)
            ))
            .style(Style::default().fg(palette.accent));
            let cells = columns.cells(
                Cell::from(marker),
                size,
                &candidate.kind,
                age,
                scope,
                &candidate.display_name(),
            );
            Row::new(cells).style(row_style)
        })
        .collect();
    rows.extend(app.visible_measurements().map(|cache| {
        let remembered = app.remembered.get(&cache.path);
        let marker = Cell::from(Span::styled(
            progress_glyph(app),
            Style::default().fg(palette.info),
        ));
        let size = Cell::from(remembered.map_or_else(
            || {
                if app.ui.unicode {
                    "sizing…".to_owned()
                } else {
                    "sizing".to_owned()
                }
            },
            |previous| format!("~{}", format_bytes(previous.bytes)),
        ))
        .style(Style::default().fg(palette.info));
        let scope = cache.scope.as_str();
        let age = remembered.and_then(RememberedCache::age_days).map_or_else(
            || {
                if app.ui.unicode {
                    "—".to_owned()
                } else {
                    "-".to_owned()
                }
            },
            |days| format!("~{days}d"),
        );
        let cells = columns.cells(
            marker,
            size,
            &cache.kind,
            age,
            scope,
            &cache.path.display().to_string(),
        );
        Row::new(cells).style(Style::default().fg(palette.muted))
    }));
    rows.extend(app.visible_native_resources().map(|resource| {
        let is_selected = app.selected_native.contains(&resource.kind);
        let marker = Cell::from(Span::styled(
            if is_selected {
                app.ui.selected_marker()
            } else if resource.cleanable {
                " "
            } else if app.ui.unicode {
                "—"
            } else {
                "-"
            },
            Style::default().fg(if is_selected {
                palette.success
            } else {
                palette.muted
            }),
        ));
        let size = Cell::from(format_bytes(resource.reclaimable_bytes))
            .style(Style::default().fg(palette.info));
        let age = if app.ui.unicode { "—" } else { "-" };
        let cells = columns.cells(
            marker,
            size,
            &resource.kind,
            age.to_owned(),
            "daemon",
            &resource.label,
        );
        Row::new(cells).style(if is_selected {
            Style::default()
                .fg(palette.text)
                .add_modifier(Modifier::BOLD)
        } else if resource.cleanable {
            Style::default().fg(palette.text)
        } else {
            Style::default().fg(palette.muted)
        })
    }));
    let selection = if app.selected_count() == 0 {
        String::new()
    } else {
        format!(
            "{}{} selected{}{}",
            app.ui.separator(),
            app.selected_count(),
            app.ui.separator(),
            format_bytes(app.selected_bytes())
        )
    };
    let title = format!(
        " Storage{}{}{}{}{}{} ",
        app.ui.separator(),
        app.view_scope.label(),
        app.ui.separator(),
        app.sort.label(app.ui.unicode),
        selection,
        if app.query.is_empty() {
            String::new()
        } else {
            format!("{}filter: {}", app.ui.separator(), app.query)
        }
    );
    let header = Row::new(columns.headers())
        .style(
            Style::default()
                .fg(palette.muted)
                .add_modifier(Modifier::BOLD),
        )
        .bottom_margin(1);
    let table = Table::new(rows, columns.widths())
        .header(header)
        .block(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_set(app.ui.border())
                .border_style(Style::default().fg(palette.surface_active))
                .title_style(
                    Style::default()
                        .fg(palette.text)
                        .add_modifier(Modifier::BOLD),
                )
                .style(Style::default().bg(palette.bg)),
        )
        .row_highlight_style(
            Style::default()
                .bg(palette.surface_active)
                .fg(palette.text)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol(if app.ui.unicode { "› " } else { "> " });
    let mut state = TableState::default();
    if app.visible_len() > 0 {
        state.select(Some(app.cursor));
    }
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_details(frame: &mut Frame, area: Rect, app: &App) {
    let palette = app.ui.palette;
    if let Some(index) = app.focused_measuring_index() {
        let cache = &app.measuring[index];
        let remembered = app.remembered.get(&cache.path);
        let scope = cache.scope.as_str();
        let mut lines = vec![
            (
                0,
                Line::from(Span::styled(
                    cache.path.display().to_string(),
                    Style::default()
                        .fg(palette.text)
                        .add_modifier(Modifier::BOLD),
                )),
            ),
            BLANK_ROW,
        ];
        lines.push(labeled(
            1,
            "Status",
            if remembered.is_some() {
                "Refreshing previous measurement".to_owned()
            } else {
                "Measuring size and age".to_owned()
            },
            palette,
        ));
        if let Some(previous) = remembered {
            lines.push(labeled(
                2,
                "Apparent",
                format!(
                    "~{} from {}",
                    format_bytes(previous.bytes),
                    previous.observed_age()
                ),
                palette,
            ));
            lines.push(labeled(
                3,
                "Allocated",
                format!(
                    "~{} from previous scan",
                    format_bytes(previous.allocated_bytes)
                ),
                palette,
            ));
        }
        lines.extend([
            labeled(
                7,
                "Type",
                format!("{}{}{}", cache.ecosystem, app.ui.separator(), cache.kind),
                palette,
            ),
            labeled(6, "Scope", scope.to_owned(), palette),
            action_row(
                Span::styled(
                    "Available when measurement finishes",
                    Style::default().fg(palette.muted),
                ),
                palette,
            ),
        ]);
        render_inspect(frame, area, app.ui, lines);
        return;
    }
    if let Some(index) = app.focused_native_index() {
        let resource = &app.native_resources[index];
        let mut lines = vec![
            (
                0,
                Line::from(Span::styled(
                    resource.label.clone(),
                    Style::default()
                        .fg(palette.text)
                        .add_modifier(Modifier::BOLD),
                )),
            ),
            BLANK_ROW,
        ];
        lines.push(labeled(2, "Usage", format_bytes(resource.bytes), palette));
        lines.push(labeled(
            1,
            "Reclaim",
            format!(
                "{} reported by Docker",
                format_bytes(resource.reclaimable_bytes)
            ),
            palette,
        ));
        lines.push(labeled(
            5,
            "Objects",
            format!(
                "{} active of {} total",
                resource.active_count, resource.total_count
            ),
            palette,
        ));
        lines.push(labeled(
            7,
            "Type",
            format!(
                "{}{}{}",
                resource.provider,
                app.ui.separator(),
                resource.kind
            ),
            palette,
        ));
        lines.push(labeled(6, "Scope", "daemon".to_owned(), palette));
        let selected = app.selected_native.contains(&resource.kind);
        let separator = app.ui.separator();
        let removal = app.removal_hint();
        let action = if resource.cleanable {
            if selected {
                format!("Selected{separator}Space unselect{separator}{removal}")
            } else {
                format!("Space select{separator}{removal}")
            }
        } else if app.selected_count() > 0 {
            format!("Inspection only{separator}{removal}")
        } else if resource.kind == "docker-images" {
            "Inspection only; cacheferret docker clean --unused-images".to_owned()
        } else {
            "Inspection only".to_owned()
        };
        lines.push(action_row(
            Span::styled(
                action,
                Style::default().fg(if resource.cleanable {
                    palette.accent
                } else {
                    palette.muted
                }),
            ),
            palette,
        ));
        render_inspect(frame, area, app.ui, lines);
        return;
    }
    let Some(index) = app.focused_index() else {
        let message = if app.candidates.is_empty()
            && app.measuring.is_empty()
            && app.native_resources.is_empty()
        {
            if app.native_inspecting || app.native_status.is_some() {
                "No filesystem caches found.".to_owned()
            } else {
                "No caches found. Enjoy the breathing room.".to_owned()
            }
        } else {
            "No caches match this view. Press Esc to clear the filter.".to_owned()
        };
        frame.render_widget(
            Paragraph::new(message)
                .style(Style::default().fg(palette.muted))
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true })
                .block(detail_block(" Details ", app.ui)),
            area,
        );
        return;
    };
    let candidate = &app.candidates[index];
    let total = app.totals.total_bytes();
    let share = share_text(candidate.bytes, total);
    let restore = if candidate.network_restore {
        "download required"
    } else {
        "local rebuild"
    };
    let allocated = if candidate.cleanable {
        format!(
            "{}  {}  {}",
            format_bytes(candidate.allocated_bytes),
            app.ui.separator().trim(),
            exclusive_bytes([candidate]).describe().map_or_else(
                || "shared or cloned blocks may remain".to_owned(),
                |frees| format!("deleting {frees}")
            )
        )
    } else {
        format_bytes(candidate.allocated_bytes)
    };
    let selected = app.selected.contains(&candidate.path);
    let separator = app.ui.separator();
    let action = if !app.candidate_is_current(candidate) {
        Span::styled("Refreshing measurement", Style::default().fg(palette.muted))
    } else if !candidate.cleanable {
        Span::styled(
            if candidate.scan_only_reason.is_some() {
                "Kept, cannot be deleted now"
            } else {
                "Scan-only, never deleted"
            },
            Style::default().fg(palette.muted),
        )
    } else {
        let removal = app.removal_hint();
        let value = if selected {
            format!("Selected{separator}Space unselect{separator}{removal}")
        } else {
            format!("Space select{separator}{removal}")
        };
        Span::styled(
            value,
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD),
        )
    };
    let mut lines = vec![
        (
            0,
            Line::from(Span::styled(
                candidate.display_name(),
                Style::default()
                    .fg(palette.text)
                    .add_modifier(Modifier::BOLD),
            )),
        ),
        BLANK_ROW,
    ];
    if let Some(reason) = &candidate.scan_only_reason {
        lines.push(labeled(1, "Kept", reason.clone(), palette));
    }
    lines.extend([
        labeled(
            2,
            "Apparent",
            format!(
                "{}  {}  {share} of total",
                format_bytes(candidate.bytes),
                app.ui.separator().trim()
            ),
            palette,
        ),
        labeled(3, "Allocated", allocated, palette),
        labeled(
            5,
            "Age",
            candidate
                .age_days
                .map_or_else(|| "unknown".to_owned(), age_text),
            palette,
        ),
        labeled(
            7,
            "Type",
            format!(
                "{}{}{}",
                candidate.ecosystem,
                app.ui.separator(),
                candidate.kind
            ),
            palette,
        ),
    ]);
    if let Some(description) = candidate_description(&candidate.kind) {
        lines.push(labeled(6, "About", description.to_owned(), palette));
    }
    if candidate.cleanable
        && let Some(note) = &candidate.protection_note
    {
        lines.push(labeled(4, "Safe", note.clone(), palette));
    }
    if candidate.cleanable {
        lines.push(labeled(4, "Restore", restore.to_owned(), palette));
    }
    lines.push(action_row(action, palette));
    render_inspect(frame, area, app.ui, lines);
}

/// One row of the details pane and its rank. When the pane is too short, the
/// rows with the highest rank are left out first.
type DetailRow = (u8, Line<'static>);

/// Space below the name, the first thing to go.
const BLANK_ROW: DetailRow = (
    u8::MAX,
    Line {
        style: Style::new(),
        alignment: None,
        spans: Vec::new(),
    },
);

/// Render the rows that fit, so the action is never cut off below the border.
fn render_inspect(frame: &mut Frame, area: Rect, ui: UiPreferences, mut rows: Vec<DetailRow>) {
    let block = detail_block(" Inspect ", ui);
    let inner = block.inner(area);
    let height =
        |(_, line): &DetailRow| wrap_rows(&line.to_string(), inner.width.max(1) as usize).len();
    while rows.iter().map(height).sum::<usize>() > inner.height as usize {
        let Some((index, _)) = rows
            .iter()
            .enumerate()
            .filter(|(_, (rank, _))| *rank > 0)
            .max_by_key(|(_, (rank, _))| *rank)
        else {
            break;
        };
        rows.remove(index);
    }
    let lines: Vec<Line> = rows.into_iter().map(|(_, line)| line).collect();
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block),
        area,
    );
}

/// Part of the total. A cache that is not empty never reads as 0%, nor one of
/// several as all of it.
fn share_text(bytes: u64, total: u64) -> String {
    if bytes == 0 || total == 0 {
        return "0%".to_owned();
    }
    let percent = (bytes as f64 / total as f64) * 100.0;
    if percent < 1.0 {
        "<1%".to_owned()
    } else if bytes < total && percent > 99.0 {
        ">99%".to_owned()
    } else {
        format!("{}%", percent.round())
    }
}

fn age_text(days: u64) -> String {
    match days {
        0 => "less than a day".to_owned(),
        1 => "1 day".to_owned(),
        _ => format!("{days} days"),
    }
}

fn candidate_description(kind: &str) -> Option<&'static str> {
    match kind {
        "macos-chrome-signing-clones" => {
            Some("APFS clones of the installed app; they share most of their disk blocks")
        }
        "macos-temporary-build-cache" => Some("recognized rebuildable output under /private/tmp"),
        "macos-temporary-workspace" => {
            Some("large temp checkout; inspect manually because work may be unique")
        }
        _ => None,
    }
}

fn detail_block(title: &'static str, ui: UiPreferences) -> Block<'static> {
    let palette = ui.palette;
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_set(ui.border())
        .border_style(Style::default().fg(palette.surface_active))
        .title_style(
            Style::default()
                .fg(palette.text)
                .add_modifier(Modifier::BOLD),
        )
        .style(Style::default().bg(palette.surface))
}

fn labeled(rank: u8, label: &'static str, value: String, palette: Palette) -> DetailRow {
    let value = Span::styled(value, Style::default().fg(palette.text));
    (rank, label_line(label, value, palette))
}

/// What the keys do with the focused item, which every pane size shows.
fn action_row(action: Span<'static>, palette: Palette) -> DetailRow {
    (0, label_line("Action", action, palette))
}

fn label_line(label: &'static str, value: Span<'static>, palette: Palette) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:<10}"), Style::default().fg(palette.muted)),
        value,
    ])
}

fn render_footer(frame: &mut Frame, area: Rect, app: &App) {
    let palette = app.ui.palette;
    let content = if app.editing_filter {
        let cursor = if app.ui.unicode { "█" } else { "_" };
        // The end of a long filter is where the typing happens.
        let mut query = format!("{}{cursor}", app.query);
        while Span::raw(query.as_str()).width() + 10 > area.width as usize {
            query.remove(0);
        }
        let room = (area.width as usize).saturating_sub(13 + Span::raw(query.as_str()).width());
        let parts = ["Enter apply", "Esc close", "Ctrl+U clear"];
        let hints = (1..=parts.len())
            .rev()
            .map(|count| parts[..count].join(app.ui.separator()))
            .find(|hints| Span::raw(hints.as_str()).width() <= room);
        Line::from(vec![
            Span::styled(
                " FILTER  ",
                Style::default()
                    .bg(palette.info)
                    .fg(palette.bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {query}"), Style::default().fg(palette.text)),
            Span::styled(
                hints.map_or_else(String::new, |hints| format!("   {hints}")),
                Style::default().fg(palette.muted),
            ),
        ])
    } else if let Some((message, shown_at)) = &app.toast {
        if shown_at.elapsed() < Duration::from_secs(4) {
            Line::from(vec![
                Span::styled(
                    if app.ui.unicode { "  ●  " } else { "  *  " },
                    Style::default().fg(palette.info),
                ),
                Span::styled(
                    truncate_end(
                        &message.replace(" · ", app.ui.separator()),
                        area.width.saturating_sub(5) as usize,
                        app.ui.unicode,
                    ),
                    Style::default().fg(palette.text),
                ),
            ])
        } else {
            footer_shortcuts(app, area.width)
        }
    } else {
        footer_shortcuts(app, area.width)
    };
    let mut lines = vec![content];
    if app.view_scope != ViewScope::Project {
        if app.native_inspecting {
            lines.push(Line::from(Span::styled(
                if app.ui.unicode {
                    "  Checking Docker storage…"
                } else {
                    "  Checking Docker storage..."
                },
                Style::default().fg(palette.info),
            )));
        } else if let Some(status) = &app.native_status {
            lines.push(Line::from(Span::styled(
                format!(
                    "  {}",
                    truncate_end(
                        status,
                        area.width.saturating_sub(2) as usize,
                        app.ui.unicode
                    )
                ),
                Style::default().fg(palette.muted),
            )));
        }
    }
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(palette.surface).fg(palette.text))
            .alignment(Alignment::Left),
        area,
    );
}

fn footer_shortcuts(app: &App, width: u16) -> Line<'static> {
    let palette = app.ui.palette;
    let covered = app.show_help || app.open_warning.is_some();
    if covered
        || matches!(
            app.phase,
            Phase::Confirming | Phase::Cleaning | Phase::Failed
        )
    {
        // The dialog or message on screen names the keys that act.
        return Line::default();
    }
    if app.phase == Phase::Reviewing {
        return Line::from(vec![
            Span::styled(
                if app.ui.unicode { "  ◐ " } else { "  * " },
                Style::default().fg(palette.info),
            ),
            Span::styled(
                "checking current cache state",
                Style::default().fg(palette.muted),
            ),
        ]);
    }
    let scanning = app.phase == Phase::Scanning;
    if scanning && app.visible_len() == 0 {
        return Line::from(vec![key("q", palette), hint("quit", palette)]);
    }
    let selectable = app.focused_is_selectable();
    // In display order, with a rank: the highest ranks go first when the
    // window is too narrow for all of them.
    let mut shortcuts = vec![(2, if app.ui.unicode { "↑↓" } else { "jk" }, "move")];
    if selectable {
        shortcuts.push((1, "space", "select"));
    }
    shortcuts.push((4, "a", "all"));
    if selectable || app.selected_count() > 0 {
        shortcuts.push((0, "d", app.removal_verb()));
    }
    shortcuts.extend([(3, "/", "filter")]);
    if app.options.scope == ScopeFilter::All {
        shortcuts.push((5, "tab", "scope"));
    }
    shortcuts.push((7, "s", "sort"));
    if !scanning {
        shortcuts.push((8, "r", "rescan"));
    }
    shortcuts.extend([(0, "?", "help"), (6, "q", "quit")]);
    let shortcut_width =
        |shortcut: &str, action: &str| Span::raw(shortcut).width() + Span::raw(action).width() + 3;
    while shortcuts
        .iter()
        .map(|(_, shortcut, action)| shortcut_width(shortcut, action))
        .sum::<usize>()
        > width as usize
    {
        let Some(least) = shortcuts.iter().map(|(rank, ..)| *rank).max() else {
            break;
        };
        shortcuts.retain(|(rank, ..)| *rank != least);
    }
    Line::from(
        shortcuts
            .into_iter()
            .flat_map(|(_, shortcut, action)| [key(shortcut, palette), hint(action, palette)])
            .collect::<Vec<_>>(),
    )
}

fn key(value: &'static str, palette: Palette) -> Span<'static> {
    Span::styled(
        format!("  {value}"),
        Style::default()
            .fg(palette.accent)
            .add_modifier(Modifier::BOLD),
    )
}

fn hint(value: &'static str, palette: Palette) -> Span<'static> {
    Span::styled(format!(" {value}"), Style::default().fg(palette.muted))
}

fn render_busy(frame: &mut Frame, area: Rect, app: &App, message: &str) {
    let palette = app.ui.palette;
    let content = vec![
        Line::from(Span::styled(
            progress_glyph(app),
            Style::default()
                .fg(palette.info)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            message,
            Style::default()
                .fg(palette.text)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "Recognized caches appear here immediately.",
            Style::default().fg(palette.muted),
        )),
    ];
    frame.render_widget(
        Paragraph::new(content)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true })
            .block(Block::default().style(Style::default().bg(palette.bg))),
        centered_rect(70, 8, area),
    );
}

fn render_error(frame: &mut Frame, area: Rect, app: &App) {
    let palette = app.ui.palette;
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                "The scan could not finish",
                Style::default()
                    .fg(palette.danger)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(
                app.error.as_deref().unwrap_or("Unknown error"),
                Style::default().fg(palette.text),
            )),
            Line::from(""),
            Line::from(Span::styled(
                if app.ui.unicode {
                    "r retry  ·  q quit"
                } else {
                    "r retry  |  q quit"
                },
                Style::default().fg(palette.muted),
            )),
        ])
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true })
        .block(detail_block(" Scan failed ", app.ui)),
        centered_rect(72, 11, area),
    );
}

fn render_reviewing(frame: &mut Frame, area: Rect, app: &App) {
    let detail = "Refreshing Docker's build cache estimate before pruning";
    render_progress_modal(
        frame,
        area,
        app,
        "Checking current cache state",
        detail,
        " Check ",
    );
}

fn render_confirmation(frame: &mut Frame, area: Rect, app: &App) {
    if app.pending_delete.is_empty() && app.pending_native.is_none() {
        return;
    }
    let palette = app.ui.palette;
    let width = centered_box(76, 1, area).width;
    let mut reasons = batch_risk_reasons(&app.pending_delete);
    if app.pending_native.is_some() {
        reasons.push("shared daemon");
        if !reasons.contains(&"download restore") {
            reasons.push("download restore");
        }
    }
    let reasons = reasons.join(app.ui.separator());
    let targets = outermost(&app.pending_delete);
    let bytes: u64 = targets.iter().map(|candidate| candidate.bytes).sum();
    let allocated_bytes: u64 = targets
        .iter()
        .map(|candidate| candidate.allocated_bytes)
        .sum();
    let count = targets.len();
    let native_bytes = app
        .pending_native
        .as_ref()
        .map_or(0, |resource| resource.reclaimable_bytes);
    let verb = removal_verb(count > 0, app.pending_native.is_some());
    let title = match verb {
        "clean" => " Confirm cleanup ".to_owned(),
        _ => format!(" Confirm {verb} "),
    };
    let (question, subject) = if count == 0 && app.pending_native.is_some() {
        (
            "Prune Docker build cache?".to_owned(),
            "Only ordinary build cache; images, containers, and volumes stay untouched".to_owned(),
        )
    } else if count == 1 && app.pending_native.is_none() {
        let candidate = targets[0];
        (
            format!("Delete {}?", candidate.kind),
            truncate_middle(
                &candidate.display_name(),
                width.saturating_sub(6) as usize,
                app.ui.unicode,
            ),
        )
    } else if app.pending_native.is_none() {
        (
            format!("Delete {count} selected caches?"),
            "Every target will be checked again immediately before removal".to_owned(),
        )
    } else {
        let total = count + usize::from(app.pending_native.is_some());
        (
            format!("Clean {total} selected storage items?"),
            "Every target is checked again immediately before cleanup".to_owned(),
        )
    };
    let lines = vec![
        Line::from(Span::styled(
            question,
            Style::default()
                .fg(palette.text)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(subject, Style::default().fg(palette.muted))),
        Line::from(""),
        Line::from(Span::styled(
            if app.pending_native.is_some() && app.pending_delete.is_empty() {
                format!("{} Docker reclaimable", format_bytes(native_bytes))
            } else if app.pending_native.is_some() {
                format!(
                    "{} filesystem  {}  {} Docker reclaimable",
                    format_bytes(bytes),
                    app.ui.separator().trim(),
                    format_bytes(native_bytes)
                )
            } else {
                format!(
                    "{} apparent  {}  {}",
                    format_bytes(bytes),
                    app.ui.separator().trim(),
                    exclusive_bytes(targets.iter().copied())
                        .describe()
                        .unwrap_or_else(|| format!("{} allocated", format_bytes(allocated_bytes)))
                )
            },
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(reasons, Style::default().fg(palette.muted))),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                " d / y ",
                Style::default()
                    .bg(palette.accent)
                    .fg(palette.bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {verb}     "), Style::default().fg(palette.text)),
            Span::styled(
                " n / Esc ",
                Style::default().bg(palette.surface_active).fg(palette.text),
            ),
            Span::styled(" cancel", Style::default().fg(palette.text)),
        ]),
    ];
    let rows: usize = lines
        .iter()
        .map(|line: &Line| {
            wrap_rows(&line.to_string(), width.saturating_sub(2).max(1) as usize).len()
        })
        .sum();
    let modal = centered_box(76, rows as u16 + 2, area);
    frame.render_widget(Clear, modal);
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .alignment(Alignment::Center)
            .block(
                Block::default()
                    .title(title)
                    .borders(Borders::ALL)
                    .border_set(app.ui.border())
                    .border_style(Style::default().fg(palette.accent))
                    .style(Style::default().bg(palette.surface).fg(palette.text)),
            ),
        modal,
    );
}

fn render_cleaning(frame: &mut Frame, area: Rect, app: &App) {
    let fallback = if app.ui.unicode {
        "Working…"
    } else {
        "Working..."
    };
    let detail = if app.deleting_native && app.deleting.is_empty() {
        "Docker build cache".into()
    } else if app.deleting_native {
        format!(
            "{} + Docker build cache",
            format_count(app.deleting.len(), "filesystem cache", "filesystem caches")
        )
        .into()
    } else if app.deleting.len() > 1 {
        format!("{} selected caches", app.deleting.len()).into()
    } else {
        app.deleting
            .first()
            .and_then(|path| path.file_name())
            .map_or_else(|| fallback.into(), |name| name.to_string_lossy())
    };
    render_progress_modal(frame, area, app, "Cleaning storage", &detail, " Clean ");
}

fn render_progress_modal(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    title: &str,
    detail: &str,
    block_title: &'static str,
) {
    let palette = app.ui.palette;
    let modal = centered_box(68, 9, area);
    frame.render_widget(Clear, modal);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                progress_glyph(app),
                Style::default().fg(palette.accent),
            )),
            Line::from(""),
            Line::from(Span::styled(
                title.to_owned(),
                Style::default()
                    .fg(palette.text)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                truncate_middle(
                    detail,
                    modal.width.saturating_sub(6) as usize,
                    app.ui.unicode,
                ),
                Style::default().fg(palette.muted),
            )),
        ])
        .alignment(Alignment::Center)
        .block(detail_block(block_title, app.ui)),
        modal,
    );
}

/// Height at which the detailed shortcut guide fits.
const HELP_HEIGHT: u16 = 17;

fn render_help(frame: &mut Frame, area: Rect, app: &App) {
    let palette = app.ui.palette;
    let modal = centered_box(78, HELP_HEIGHT, area);
    frame.render_widget(Clear, modal);
    let compact = modal.width < 72 || modal.height < HELP_HEIGHT;
    let rows = if compact {
        [
            ("Up/Down j/k", "Move"),
            ("Space", "Select and move down"),
            ("a", "Select/unselect visible"),
            ("d", "Delete selection or focused item"),
            ("/", "Filter"),
            ("Tab", "Cycle scope"),
            ("s", "Cycle sort"),
            ("w", "Show scan warnings"),
            ("r", "Scan again"),
            ("q / Ctrl+C", "Quit"),
        ]
    } else {
        [
            (
                if app.ui.unicode {
                    "↑ / ↓  j / k"
                } else {
                    "Up/Down j/k"
                },
                "Move through caches",
            ),
            ("Space", "Select or unselect, then move down"),
            ("a", "Select or unselect all visible caches"),
            ("d", "Delete the selection, or the focused item"),
            ("/", "Filter by path, kind, or ecosystem"),
            ("Tab", "Cycle all, project, and global caches"),
            ("s", "Cycle size, age, and name sorting"),
            ("w", "Show what the scan could not check"),
            ("r", "Scan again"),
            ("q / Ctrl+C", "Quit"),
        ]
    };
    let mut lines = if compact {
        Vec::new()
    } else {
        vec![
            Line::from(Span::styled(
                "Space builds a batch; d deletes it.",
                Style::default()
                    .fg(palette.text)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
        ]
    };
    lines.extend(rows.into_iter().map(|(shortcut, description)| {
        Line::from(vec![
            Span::styled(
                format!("{shortcut:<15}"),
                Style::default()
                    .fg(palette.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(description, Style::default().fg(palette.text)),
        ])
    }));
    lines.push(Line::from(""));
    if !compact {
        lines.push(Line::from(Span::styled(
            if app.phase == Phase::Scanning {
                "Measured caches can be deleted while the rest of the scan continues."
            } else if app.ui.unicode {
                "× scan-only · — inspection-only · Docker build cache asks first"
            } else {
                "x scan-only | - inspection-only | Docker build cache asks first"
            },
            Style::default().fg(palette.muted),
        )));
    }
    lines.push(Line::from(Span::styled(
        "Press ? or Esc to close",
        Style::default().fg(palette.info),
    )));
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::default()
                .title(" Keyboard ")
                .borders(Borders::ALL)
                .border_set(app.ui.border())
                .border_style(Style::default().fg(palette.info))
                .style(Style::default().bg(palette.surface).fg(palette.text)),
        ),
        modal,
    );
}

/// Split `text` into rows of at most `width` columns, at a space where the row
/// has one. Nothing is dropped, so a path stays complete.
fn wrap_rows(text: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    for character in text.chars() {
        row.push(character);
        while Span::raw(row.as_str()).width() > width && row.chars().count() > 1 {
            let end = row
                .trim_end()
                .rfind(' ')
                .map_or(row.len() - character.len_utf8(), |space| space + 1);
            let rest = row.split_off(end);
            rows.push(std::mem::replace(&mut row, rest));
        }
    }
    rows.push(row);
    rows
}

/// Show the warnings from row `first` on, and keep that row in range.
fn render_warnings(frame: &mut Frame, area: Rect, app: &mut App, first: usize) {
    let palette = app.ui.palette;
    let modal = centered_box(100, 20, area);
    frame.render_widget(Clear, modal);
    let block = Block::default()
        .title(format!(" Warnings ({}) ", app.warnings.len()))
        .borders(Borders::ALL)
        .border_set(app.ui.border())
        .border_style(Style::default().fg(palette.info))
        .style(Style::default().bg(palette.surface).fg(palette.text));
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(block.inner(modal));
    frame.render_widget(block, modal);
    let lines: Vec<Line> = if app.warnings.is_empty() {
        vec![Line::from(if app.phase == Phase::Scanning {
            "No warnings so far."
        } else {
            "The scan had no warnings."
        })]
    } else {
        let width = sections[0].width as usize;
        let height = sections[0].height as usize;
        let mut rows: Vec<Line> = Vec::new();
        for (warning, number) in app.warnings.iter().zip(1..) {
            let number = format!("{number}. ");
            for (index, row) in wrap_rows(&format!("{number}{warning}"), width)
                .into_iter()
                .enumerate()
            {
                rows.push(match row.strip_prefix(&number) {
                    Some(text) if index == 0 => Line::from(vec![
                        Span::styled(number.clone(), Style::default().fg(palette.muted)),
                        Span::raw(text.to_owned()),
                    ]),
                    _ => Line::from(row),
                });
            }
        }
        let first = first.min(rows.len().saturating_sub(height));
        app.open_warning = Some(first);
        rows.into_iter().skip(first).take(height).collect()
    };
    frame.render_widget(Paragraph::new(lines), sections[0]);
    frame.render_widget(
        Paragraph::new(format!("j/k move{}Esc close", app.ui.separator()))
            .style(Style::default().fg(palette.info)),
        sections[1],
    );
}

fn render_too_small(frame: &mut Frame, area: Rect, ui: UiPreferences) {
    let palette = ui.palette;
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                "CacheFerret needs a little more room",
                Style::default()
                    .fg(palette.accent)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                if ui.unicode {
                    "Resize to at least 58 × 16 · q to quit"
                } else {
                    "Resize to at least 58 x 16 | q to quit"
                },
                Style::default().fg(palette.muted),
            )),
        ])
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true }),
        centered_rect(90, 4, area),
    );
}

fn progress_glyph(app: &App) -> &'static str {
    if !app.ui.unicode {
        return "*";
    }
    if !app.ui.animate {
        return "●";
    }
    let frames = ["◐", "◓", "◑", "◒"];
    frames[(app.scan_started.elapsed().as_millis() / 120) as usize % frames.len()]
}

fn truncate_end(value: &str, max_chars: usize, unicode: bool) -> String {
    if value.chars().count() <= max_chars {
        return value.to_owned();
    }
    let marker = if unicode { "…" } else { "..." };
    let kept = max_chars.saturating_sub(marker.chars().count());
    let start: String = value.chars().take(kept).collect();
    format!("{}{marker}", start.trim_end())
}

fn truncate_middle(value: &str, max_chars: usize, unicode: bool) -> String {
    let count = value.chars().count();
    if count <= max_chars {
        return value.to_owned();
    }
    let marker = if unicode { "…" } else { "..." };
    let marker_width = marker.chars().count();
    if max_chars <= marker_width + 1 {
        return value.chars().take(max_chars).collect();
    }
    let left = (max_chars - marker_width) / 2;
    let right = max_chars - marker_width - left;
    let start: String = value.chars().take(left).collect();
    let end: String = value
        .chars()
        .rev()
        .take(right)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{start}{marker}{end}")
}

fn centered_box(max_width: u16, max_height: u16, area: Rect) -> Rect {
    let width = max_width.min(area.width.saturating_sub(2)).max(1);
    let height = max_height.min(area.height.saturating_sub(2)).max(1);
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

fn centered_rect(percent_x: u16, height: u16, area: Rect) -> Rect {
    let height = height.min(area.height);
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(area.height.saturating_sub(height) / 2),
            Constraint::Length(height),
            Constraint::Min(0),
        ])
        .split(area);
    let horizontal = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1]);
    horizontal[1]
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::SystemTime;

    use cacheferret::discover;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use tempfile::tempdir;

    use super::*;

    fn options() -> Options {
        Options {
            roots: vec![PathBuf::from(".")],
            scope: ScopeFilter::All,
            kinds: Vec::new(),
        }
    }

    fn test_app(options: Options) -> App {
        App::with_ui(options, UiPreferences::rich())
    }

    fn discovered(path: PathBuf) -> DiscoveredCache {
        DiscoveredCache {
            kind: "cargo-target".to_owned(),
            ecosystem: "rust".to_owned(),
            scope: CacheScope::Project,
            path,
            cleanable: true,
        }
    }

    fn receive_worker(app: &mut App, tx: &Sender<WorkerMessage>, rx: &Receiver<WorkerMessage>) {
        let message = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        app.handle_worker(message, tx);
    }

    fn render_buffer(app: &mut App, width: u16, height: u16) -> Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| render(frame, app)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn render_text(app: &mut App, width: u16, height: u16) -> String {
        let buffer = render_buffer(app, width, height);
        let mut output = String::new();
        for y in 0..height {
            for x in 0..width {
                output.push_str(buffer[(x, y)].symbol());
            }
            output.push('\n');
        }
        output
    }

    fn project_app() -> (tempfile::TempDir, PathBuf, App) {
        let temp = tempdir().unwrap();
        let project = temp.path().join("demo");
        let target = project.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();
        fs::write(target.join("artifact"), [7_u8; 64]).unwrap();
        let options = Options {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
        };
        let report = discover(&DiscoveryOptions {
            roots: options.roots.clone(),
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        })
        .unwrap();
        let mut app = test_app(options);
        let (tx, _rx) = mpsc::channel();
        app.handle_worker(WorkerMessage::ScanFinished(Ok(report)), &tx);
        (temp, target, app)
    }

    #[test]
    fn the_filter_matches_the_label_shown_for_native_rows() {
        let (_temp, _target, mut app) = project_app();
        app.candidates[0].label = Some("iPhone 17 Pro (iOS 26.5)".to_owned());
        for (query, expected) in [("iphone 17 pro", 1), ("IOS 26.5", 1), ("ipad", 0)] {
            app.query = query.to_owned();
            app.rebuild_visible();
            assert_eq!(app.visible.len(), expected, "{query}");
        }
    }

    fn two_project_app() -> (tempfile::TempDir, Vec<PathBuf>, App) {
        let temp = tempdir().unwrap();
        let mut targets = Vec::new();
        for name in ["alpha", "beta"] {
            let project = temp.path().join(name);
            let target = project.join("target");
            fs::create_dir_all(&target).unwrap();
            fs::write(
                project.join("Cargo.toml"),
                format!("[package]\nname='{name}'\n"),
            )
            .unwrap();
            fs::write(target.join("artifact"), [7_u8; 64]).unwrap();
            targets.push(target);
        }
        let options = Options {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
        };
        let report = discover(&DiscoveryOptions {
            roots: options.roots.clone(),
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        })
        .unwrap();
        let mut app = test_app(options);
        let (tx, _rx) = mpsc::channel();
        app.handle_worker(WorkerMessage::ScanFinished(Ok(report)), &tx);
        (temp, targets, app)
    }

    #[test]
    fn scope_and_sort_cycles_are_predictable() {
        assert_eq!(ViewScope::All.next(), ViewScope::Project);
        assert_eq!(ViewScope::Project.next(), ViewScope::Global);
        assert_eq!(ViewScope::Global.next(), ViewScope::All);
        assert_eq!(SortOrder::Size.next(), SortOrder::Age);
        assert_eq!(SortOrder::Age.next(), SortOrder::Name);
        assert_eq!(SortOrder::Name.next(), SortOrder::Size);
    }

    #[test]
    fn empty_app_never_moves_cursor_out_of_bounds() {
        let mut app = test_app(options());
        app.move_cursor(10);
        assert_eq!(app.cursor, 0);
        app.move_cursor(-10);
        assert_eq!(app.cursor, 0);
    }

    #[test]
    fn recognized_cache_appears_while_it_is_still_being_measured() {
        let mut app = test_app(options());
        let path = PathBuf::from("/work/demo/target");
        let (tx, _rx) = mpsc::channel();

        app.handle_worker(WorkerMessage::ScanDiscovered(discovered(path.clone())), &tx);
        let output = render_text(&mut app, 100, 24);

        assert_eq!(app.phase, Phase::Scanning);
        assert!(output.contains("cargo-target"), "{output}");
        assert!(output.contains(&path.display().to_string()), "{output}");
        assert!(output.contains("sizing…"), "{output}");
        assert!(output.contains("0 measured"), "{output}");
        assert!(output.contains("1 sizing"), "{output}");
        assert_eq!(app.focused_path().as_ref(), Some(&path));
        assert!(app.focused_measuring_index().is_some());
        assert!(app.selected.is_empty());
        assert!(output.contains("Measuring size and age"), "{output}");

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &tx,
        );
        assert!(app.selected.is_empty());
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|(message, _)| message.contains("finish sizing"))
        );
    }

    #[test]
    fn remembered_cache_is_immediate_honest_and_not_selectable() {
        let path = PathBuf::from("/work/remembered/target");
        let mut app = App::with_ui_and_remembered(
            options(),
            UiPreferences::rich(),
            vec![RememberedCache {
                kind: "cargo-target".to_owned(),
                ecosystem: "rust".to_owned(),
                scope: CacheScope::Project,
                path: path.clone(),
                bytes: 2 * 1024 * 1024,
                allocated_bytes: 1024 * 1024,
                modified_unix: None,
                cleanable: true,
                observed_unix: u64::MAX,
            }],
        );
        app.refreshing = true;
        let (tx, _rx) = mpsc::channel();

        let output = render_text(&mut app, 100, 24);

        assert_eq!(app.focused_path().as_ref(), Some(&path));
        assert!(output.contains("~2.0 MiB"), "{output}");
        assert!(
            output.contains("Refreshing previous measurement"),
            "{output}"
        );
        assert!(output.contains("from moments ago"), "{output}");
        assert!(
            output.contains("Available when measurement finishes"),
            "{output}"
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &tx,
        );
        assert!(app.selected.is_empty());
        app.begin_delete(&tx);
        assert_eq!(app.phase, Phase::Scanning);
        assert!(app.pending_delete.is_empty());
    }

    #[test]
    fn progressive_scan_keeps_plain_ascii_terminals_clean() {
        let mut app = test_app(options());
        app.ui = UiPreferences::from_values(true, Some("dumb"), None, Some("C"), true, true);
        let (tx, _rx) = mpsc::channel();
        app.handle_worker(
            WorkerMessage::ScanDiscovered(discovered(PathBuf::from("/work/demo/target"))),
            &tx,
        );

        let output = render_text(&mut app, 80, 24);

        assert!(output.contains("sizing"), "{output}");
        for glyph in ["◉", "●", "›", "◐", "…", "—", "·", "↑", "↓"] {
            assert!(!output.contains(glyph), "found unicode glyph {glyph:?}");
        }
    }

    #[test]
    fn progressive_measurement_preserves_the_focused_cache_while_resorting() {
        let (_temp, _targets, mut app) = two_project_app();
        app.phase = Phase::Scanning;
        app.cursor = 1;
        app.focus_user_owned = true;
        let focused = app.focused_path().unwrap();
        let mut larger = app.candidates[0].clone();
        larger.path = PathBuf::from("/work/largest/target");
        larger.bytes = 1024 * 1024;
        let (tx, _rx) = mpsc::channel();

        app.handle_worker(WorkerMessage::ScanMeasured(larger), &tx);

        assert_eq!(app.focused_path().as_ref(), Some(&focused));
        assert_eq!(
            app.candidates[app.visible[0]].path,
            PathBuf::from("/work/largest/target")
        );
    }

    #[test]
    fn untouched_focus_follows_the_largest_measured_cache() {
        let (_temp, _targets, source) = two_project_app();
        let mut smaller = source.candidates[0].clone();
        smaller.path = PathBuf::from("/work/smaller/target");
        smaller.bytes = 64;
        let mut larger = source.candidates[1].clone();
        larger.path = PathBuf::from("/work/larger/target");
        larger.bytes = 4096;
        let mut app = test_app(source.options.clone());
        let (tx, _rx) = mpsc::channel();

        app.handle_worker(
            WorkerMessage::ScanDiscovered(discovered(smaller.path.clone())),
            &tx,
        );
        assert_eq!(app.focused_path().as_ref(), Some(&smaller.path));
        app.handle_worker(WorkerMessage::ScanMeasured(smaller.clone()), &tx);
        app.handle_worker(
            WorkerMessage::ScanDiscovered(discovered(larger.path.clone())),
            &tx,
        );
        app.handle_worker(WorkerMessage::ScanMeasured(larger.clone()), &tx);

        assert!(!app.focus_user_owned);
        assert_eq!(app.focused_path().as_ref(), Some(&larger.path));
        assert_eq!(app.candidates[app.visible[0]].path, larger.path);
        assert!(app.selected.is_empty());
    }

    #[test]
    fn user_focused_sizing_row_stays_focused_as_measurements_reorder() {
        let (_temp, _targets, source) = two_project_app();
        let first_path = PathBuf::from("/work/first/target");
        let second_path = PathBuf::from("/work/second/target");
        let mut first = source.candidates[0].clone();
        first.path = first_path.clone();
        first.bytes = 8192;
        let mut second = source.candidates[1].clone();
        second.path = second_path.clone();
        second.bytes = 64;
        let mut app = test_app(source.options.clone());
        let (tx, _rx) = mpsc::channel();

        app.handle_worker(
            WorkerMessage::ScanDiscovered(discovered(first_path.clone())),
            &tx,
        );
        app.handle_worker(
            WorkerMessage::ScanDiscovered(discovered(second_path.clone())),
            &tx,
        );
        app.move_cursor(1);
        assert_eq!(app.focused_path().as_ref(), Some(&second_path));
        assert!(app.focus_user_owned);

        app.handle_worker(WorkerMessage::ScanMeasured(second), &tx);
        assert_eq!(app.focused_path().as_ref(), Some(&second_path));
        app.handle_worker(WorkerMessage::ScanMeasured(first), &tx);

        assert_eq!(app.focused_path().as_ref(), Some(&second_path));
        assert_eq!(app.candidates[app.visible[0]].path, first_path);
    }

    #[test]
    fn measured_cache_can_be_deleted_before_scan_finishes_without_resurrection() {
        let (_temp, target, mut app) = project_app();
        app.phase = Phase::Scanning;
        app.scan_active = true;
        let candidate = app.candidates[0].clone();
        let (tx, rx) = mpsc::channel();

        for width in [60, 80, 120] {
            let output = render_text(&mut app, width, 24);
            assert!(output.contains("d delete"), "{output}");
            assert!(!output.contains("delete when ready"), "{output}");
        }
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.phase, Phase::Confirming);
        assert!(
            rx.try_recv().is_err(),
            "confirmation needs no background measurement"
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.phase, Phase::Cleaning);
        receive_worker(&mut app, &tx, &rx);
        assert!(!target.exists());
        assert_eq!(app.phase, Phase::Scanning);

        app.handle_worker(
            WorkerMessage::ScanDiscovered(discovered(candidate.path.clone())),
            &tx,
        );
        app.handle_worker(WorkerMessage::ScanMeasured(candidate.clone()), &tx);
        assert!(app.candidates.is_empty());
        assert!(app.measuring.is_empty());
        app.handle_worker(
            WorkerMessage::ScanFinished(Ok(ScanReport {
                candidates: vec![candidate],
                warnings: Vec::new(),
            })),
            &tx,
        );
        assert_eq!(app.phase, Phase::Ready);
        assert!(app.candidates.is_empty());
    }

    #[test]
    fn scan_completion_does_not_dismiss_confirmation_or_cleanup() {
        for finish_during_cleanup in [false, true] {
            let (_temp, target, mut app) = project_app();
            app.phase = Phase::Scanning;
            app.scan_active = true;
            let candidates = app.candidates.clone();
            let (tx, rx) = mpsc::channel();
            app.begin_delete(&tx);
            if finish_during_cleanup {
                app.confirm_delete(&tx);
            }
            let phase = app.phase;
            app.handle_worker(
                WorkerMessage::ScanFinished(Ok(ScanReport {
                    candidates,
                    warnings: Vec::new(),
                })),
                &tx,
            );
            assert_eq!(app.phase, phase);
            if !finish_during_cleanup {
                app.confirm_delete(&tx);
            }
            receive_worker(&mut app, &tx, &rx);
            assert_eq!(app.phase, Phase::Ready);
            assert!(!target.exists());
            assert!(app.candidates.is_empty());
        }
    }

    #[test]
    fn scan_failure_does_not_dismiss_confirmation_and_cancel_resumes_scan() {
        let (_temp, target, mut app) = project_app();
        app.phase = Phase::Scanning;
        app.scan_active = true;
        let (tx, _rx) = mpsc::channel();
        app.handle_worker(
            WorkerMessage::ScanDiscovered(discovered(PathBuf::from("/work/sizing/target"))),
            &tx,
        );
        app.begin_delete(&tx);
        app.cancel_delete();
        assert_eq!(app.phase, Phase::Scanning);
        app.begin_delete(&tx);
        app.handle_worker(
            WorkerMessage::ScanFinished(Err(Error::InvalidPath {
                path: PathBuf::from("/missing"),
            })),
            &tx,
        );
        assert_eq!(app.phase, Phase::Confirming);
        assert!(render_text(&mut app, 80, 24).contains("Confirm delete"));
        app.cancel_delete();
        assert_eq!(app.phase, Phase::Ready);
        assert!(target.exists());
    }

    #[test]
    fn scanning_batch_selects_only_current_measurements() {
        let (_temp, _targets, mut app) = two_project_app();
        app.phase = Phase::Scanning;
        app.scan_active = true;
        app.refreshing = true;
        let candidate = app.candidates[0].clone();
        let (tx, _rx) = mpsc::channel();
        app.begin_delete(&tx);
        assert_eq!(app.phase, Phase::Scanning);
        app.handle_worker(WorkerMessage::ScanMeasured(candidate.clone()), &tx);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.selected, HashSet::from([candidate.path.clone()]));
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.phase, Phase::Confirming);
        assert_eq!(app.pending_delete.len(), 1);
        assert_eq!(app.pending_delete[0].path, candidate.path);
    }

    #[test]
    fn rescan_keeps_the_previous_workspace_visible_until_results_arrive() {
        let (_temp, target, mut app) = project_app();
        let (tx, _rx) = mpsc::channel();

        app.begin_scan(&tx);
        let output = render_text(&mut app, 100, 24);

        assert_eq!(app.phase, Phase::Scanning);
        assert!(app.refreshing);
        assert!(output.contains(&target.display().to_string()), "{output}");
        assert!(output.contains("0 refreshed"), "{output}");
        assert!(!output.contains("Recognized caches appear here immediately."));
    }

    #[test]
    fn completed_rescan_replaces_stale_rows_with_the_authoritative_snapshot() {
        let (_temp, _target, mut app) = project_app();
        let (tx, _rx) = mpsc::channel();
        app.phase = Phase::Scanning;
        app.refreshing = true;

        app.handle_worker(
            WorkerMessage::ScanFinished(Ok(ScanReport {
                candidates: Vec::new(),
                warnings: Vec::new(),
            })),
            &tx,
        );

        assert_eq!(app.phase, Phase::Ready);
        assert!(app.candidates.is_empty());
        assert!(!app.refreshing);
    }

    #[test]
    fn failed_rescan_keeps_previous_results_available() {
        let (_temp, target, mut app) = project_app();
        let (tx, _rx) = mpsc::channel();
        app.phase = Phase::Scanning;
        app.refreshing = true;

        app.handle_worker(
            WorkerMessage::ScanFinished(Err(Error::InvalidPath {
                path: PathBuf::from("/missing"),
            })),
            &tx,
        );

        assert_eq!(app.phase, Phase::Ready);
        assert_eq!(app.candidates.len(), 1);
        assert_eq!(app.candidates[0].path, target.canonicalize().unwrap());
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|(message, _)| message.contains("showing previous results"))
        );
    }

    #[test]
    fn space_selects_and_advances_while_a_toggles_the_visible_batch() {
        let (_temp, _targets, mut app) = two_project_app();
        let (tx, _rx) = mpsc::channel();

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.selected.len(), 1);
        assert_eq!(app.cursor, 1);

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.selected.len(), 2);

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            &tx,
        );
        assert!(app.selected.is_empty());
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.selected.len(), 2);
    }

    #[test]
    fn d_reviews_confirms_and_deletes_the_selected_batch() {
        let (_temp, targets, mut app) = two_project_app();
        let (tx, rx) = mpsc::channel();

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            &tx,
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.phase, Phase::Confirming);
        assert_eq!(app.pending_delete.len(), 2);
        assert!(render_text(&mut app, 80, 24).contains("Delete 2 selected caches?"));

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.phase, Phase::Cleaning);
        receive_worker(&mut app, &tx, &rx);

        assert!(targets.iter().all(|target| !target.exists()));
        assert!(app.selected.is_empty());
        assert!(app.candidates.is_empty());
    }

    #[test]
    fn d_prompts_for_a_recent_cache_then_y_deletes_it() {
        let temp = tempdir().unwrap();
        let project = temp.path().join("demo");
        let target = project.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();

        let mut app = test_app(Options {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
        });
        let report = discover(&DiscoveryOptions {
            roots: app.options.roots.clone(),
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        })
        .unwrap();
        let (tx, rx) = mpsc::channel();
        app.handle_worker(WorkerMessage::ScanFinished(Ok(report)), &tx);

        let candidate = &app.candidates[0];
        assert!(candidate.protected);
        assert!(candidate.cleanable);

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.phase, Phase::Confirming);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.phase, Phase::Ready);
        assert!(target.exists());
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.phase, Phase::Confirming);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.phase, Phase::Cleaning);
        receive_worker(&mut app, &tx, &rx);

        assert!(!target.exists());
        assert_eq!(app.phase, Phase::Ready);
    }

    #[test]
    fn a_scan_only_cache_can_be_neither_selected_nor_deleted() {
        let (_temp, target, mut app) = project_app();
        app.candidates[0].cleanable = false;

        let output = render_text(&mut app, 140, 40);
        assert!(output.contains("Scan-only, never deleted"), "{output}");
        for key in [' ', 'a', 'd', 'y'] {
            press(&mut app, KeyCode::Char(key));
            assert!(app.selected.is_empty(), "{key:?} selected it");
            assert_eq!(app.phase, Phase::Ready, "{key:?} started a deletion");
        }
        for key in [' ', 'd'] {
            app.toast = None;
            press(&mut app, KeyCode::Char(key));
            let output = render_text(&mut app, 140, 40);
            assert!(output.contains("cannot be rebuilt"), "{key:?}\n{output}");
        }
        assert!(target.exists());
    }

    #[test]
    fn a_rescan_unselects_a_cache_that_became_scan_only() {
        let (tx, _rx) = mpsc::channel();
        for finished in [false, true] {
            let (_temp, target, mut app) = project_app();
            press(&mut app, KeyCode::Char(' '));
            assert_eq!(app.selected.len(), 1);

            let mut candidate = app.candidates[0].clone();
            candidate.cleanable = false;
            candidate.scan_only_reason = Some("pinned by /p/rust-toolchain.toml".to_owned());
            let message = if finished {
                WorkerMessage::ScanFinished(Ok(ScanReport {
                    candidates: vec![candidate],
                    warnings: Vec::new(),
                }))
            } else {
                WorkerMessage::ScanMeasured(candidate)
            };
            app.handle_worker(message, &tx);

            assert!(app.selected.is_empty(), "finished: {finished}");
            press(&mut app, KeyCode::Char('d'));
            assert_eq!(app.phase, Phase::Ready);
            assert!(target.exists());
        }
    }

    #[test]
    fn d_immediately_deletes_an_ordinary_project_cache() {
        let temp = tempdir().unwrap();
        let project = temp.path().join("demo");
        let target = project.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();

        let old = SystemTime::now() - Duration::from_secs(30 * 86_400);
        fs::File::open(&target).unwrap().set_modified(old).unwrap();

        let mut app = test_app(Options {
            roots: vec![temp.path().to_path_buf()],
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
        });
        let report = discover(&DiscoveryOptions {
            roots: app.options.roots.clone(),
            scope: ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 0,
        })
        .unwrap();
        let (tx, rx) = mpsc::channel();
        app.handle_worker(WorkerMessage::ScanFinished(Ok(report)), &tx);

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.phase, Phase::Cleaning);
        receive_worker(&mut app, &tx, &rx);

        assert!(!target.exists());
    }

    #[test]
    fn quit_keys_do_not_interrupt_an_active_cleanup() {
        let mut app = test_app(options());
        app.phase = Phase::Cleaning;
        let (tx, _rx) = mpsc::channel();

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
            &tx,
        );
        assert!(!app.should_quit);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &tx,
        );
        assert!(!app.should_quit);
    }

    #[test]
    fn deletion_reuses_displayed_measurement_but_still_checks_ownership() {
        let (_temp, target, mut app) = project_app();
        let measured_bytes = app.candidates[0].bytes;
        fs::write(target.join("new-artifact"), [0_u8; 128]).unwrap();
        let (tx, rx) = mpsc::channel();
        app.begin_delete(&tx);
        assert_eq!(app.phase, Phase::Confirming);
        assert_eq!(app.pending_delete[0].bytes, measured_bytes);
        assert!(rx.try_recv().is_err());
        fs::remove_file(target.parent().unwrap().join("Cargo.toml")).unwrap();
        app.confirm_delete(&tx);
        assert_eq!(app.phase, Phase::Cleaning);
        receive_worker(&mut app, &tx, &rx);
        assert!(target.exists());
        assert!(
            app.toast
                .as_ref()
                .unwrap()
                .0
                .contains("ownership markers disappeared")
        );
    }

    #[test]
    fn terminal_preferences_cover_truecolor_plain_ascii_and_reduced_motion() {
        let truecolor = UiPreferences::from_values(
            false,
            Some("xterm-256color"),
            Some("truecolor"),
            Some("en_US.UTF-8"),
            false,
            false,
        );
        assert_eq!(truecolor.palette, Palette::TRUECOLOR);
        assert!(truecolor.unicode);
        assert!(truecolor.animate);

        let ansi256 = UiPreferences::from_values(
            false,
            Some("xterm-256color"),
            None,
            Some("en_US.UTF-8"),
            false,
            false,
        );
        assert_eq!(ansi256.palette, Palette::ANSI256);

        let ansi16 = UiPreferences::from_values(
            false,
            Some("vt100"),
            None,
            Some("en_US.UTF-8"),
            false,
            false,
        );
        assert_eq!(ansi16.palette, Palette::ANSI16);

        let plain = UiPreferences::from_values(true, Some("xterm"), None, Some("C"), true, true);
        assert_eq!(plain.palette, Palette::PLAIN);
        assert!(!plain.unicode);
        assert!(!plain.animate);

        let dumb = UiPreferences::from_values(
            false,
            Some("dumb"),
            Some("truecolor"),
            Some("en_US.UTF-8"),
            false,
            false,
        );
        assert_eq!(dumb.palette, Palette::PLAIN);
        assert!(!dumb.unicode);
        assert!(!dumb.animate);
    }

    #[test]
    fn a_protection_note_drops_the_recent_risk_and_shows_in_the_inspector() {
        let (_temp, _target, mut app) = project_app();
        let mut candidate = app.candidates[0].clone();
        candidate.age_days = Some(0);
        candidate.bytes = 1;
        assert!(risk_reasons(&candidate).contains(&"recent"));

        candidate.protection_note = Some("the next build recreates it".to_owned());
        assert!(!risk_reasons(&candidate).contains(&"recent"));
        candidate.age_days = None;
        assert!(
            risk_reasons(&candidate).contains(&"unknown age"),
            "a note does not vouch for an unknown age"
        );

        app.candidates[0].protection_note = Some("the next build recreates it".to_owned());
        let output = render_text(&mut app, 120, 30);
        assert!(output.contains("the next build recreates"), "{output}");
    }

    #[test]
    fn the_images_row_points_to_the_cli_removal() {
        let resource = |kind: &str| NativeResource {
            provider: "docker".to_owned(),
            scope: "daemon".to_owned(),
            kind: kind.to_owned(),
            label: kind.to_owned(),
            total_count: 1,
            active_count: 0,
            bytes: 1,
            reclaimable_bytes: 1,
            cleanable: false,
        };
        assert!(
            inspection_only_message(&resource("docker-images"))
                .contains("cacheferret docker clean --unused-images")
        );
        for message in
            ["docker-images", "docker-volumes"].map(|kind| inspection_only_message(&resource(kind)))
        {
            assert!(
                message.len() + 4 <= 58,
                "fits the narrowest window: {message}"
            );
        }
        assert_eq!(
            inspection_only_message(&resource("docker-volumes")),
            "This Docker resource is inspection-only"
        );
    }

    #[test]
    fn minimum_size_confirmation_keeps_risk_and_controls_visible() {
        let (_temp, _target, mut app) = project_app();
        let mut candidate = app.candidates[0].clone();
        candidate.path = PathBuf::from(
            "/a/very/long/project/path/that/must/not/push/the/destructive/controls/offscreen/target",
        );
        app.pending_delete = vec![candidate];
        app.phase = Phase::Confirming;

        let output = render_text(&mut app, 58, 16);

        assert!(output.contains("Confirm delete"));
        assert!(output.contains("Delete cargo-target?"));
        assert!(output.contains("recent"));
        assert!(output.contains("d / y"));
        assert!(output.contains("n / Esc"));
    }

    #[test]
    fn pending_docker_inspection_stays_visible_without_blocking_filesystem_cleanup() {
        let (_temp, target, mut app) = project_app();
        app.options.scope = ScopeFilter::All;
        app.view_scope = ViewScope::All;
        app.native_inspecting = true;
        app.phase = Phase::Scanning;
        let candidates = app.candidates.clone();
        let (tx, _rx) = mpsc::channel();
        app.handle_worker(
            WorkerMessage::ScanFinished(Ok(ScanReport {
                candidates,
                warnings: Vec::new(),
            })),
            &tx,
        );

        assert_eq!(app.phase, Phase::Ready);
        for (width, height) in [(58, 16), (80, 24), (120, 30)] {
            let output = render_text(&mut app, width, height);
            assert!(output.contains("Checking Docker storage"), "{output}");
            assert!(output.contains("d delete"), "{output}");
        }
        app.ui = UiPreferences::from_values(true, Some("dumb"), None, Some("C"), true, true);
        let output = render_text(&mut app, 80, 24);
        assert!(output.contains("Checking Docker storage..."), "{output}");
        assert!(!output.contains('…'), "{output}");
        app.begin_delete(&tx);
        assert_eq!(app.phase, Phase::Confirming);
        assert!(target.exists());
    }

    #[test]
    fn pending_docker_inspection_does_not_claim_an_empty_disk() {
        let mut app = test_app(options());
        app.native_inspecting = true;
        let (tx, _rx) = mpsc::channel();
        app.handle_worker(
            WorkerMessage::ScanFinished(Ok(ScanReport {
                candidates: Vec::new(),
                warnings: Vec::new(),
            })),
            &tx,
        );
        assert!(app.toast.is_none());
        let output = render_text(&mut app, 80, 24);
        assert!(output.contains("No filesystem caches found"), "{output}");
        assert!(output.contains("Checking Docker storage"), "{output}");
    }

    #[test]
    fn docker_timeout_stays_explicit_until_successful_retry() {
        let (_temp, _target, mut app) = project_app();
        app.options.scope = ScopeFilter::All;
        app.view_scope = ViewScope::All;
        app.native_inspecting = true;
        let (tx, _rx) = mpsc::channel();
        app.handle_worker(
            WorkerMessage::NativeInspected(NativeReport {
                provider: "docker".to_owned(),
                available: false,
                resources: Vec::new(),
                diagnostics: vec![NativeDiagnostic {
                    provider: "docker".to_owned(),
                    kind: "timeout".to_owned(),
                    message: "Docker storage inspection timed out after 60 seconds".to_owned(),
                    retryable: true,
                }],
            }),
            &tx,
        );
        assert!(!app.native_inspecting);
        assert!(app.toast.is_none());
        app.toast = None;
        let output = render_text(&mut app, 58, 16);
        assert!(
            output.contains("Docker inspection timed out; r retry"),
            "{output}"
        );
        assert!(!output.contains("Checking Docker storage"), "{output}");

        app.native_inspecting = true;
        app.handle_worker(
            WorkerMessage::NativeInspected(NativeReport {
                provider: "docker".to_owned(),
                available: true,
                resources: Vec::new(),
                diagnostics: Vec::new(),
            }),
            &tx,
        );
        assert!(!app.native_inspecting);
        assert!(app.native_status.is_none());
    }

    #[test]
    fn docker_inspection_only_storage_cannot_be_selected_or_deleted() {
        let mut app = test_app(options());
        app.phase = Phase::Ready;
        let (tx, _rx) = mpsc::channel();
        app.handle_worker(
            WorkerMessage::NativeInspected(NativeReport {
                provider: "docker".to_owned(),
                available: true,
                resources: vec![NativeResource {
                    provider: "docker".to_owned(),
                    scope: "daemon".to_owned(),
                    kind: "docker-images".to_owned(),
                    label: "Docker images".to_owned(),
                    total_count: 12,
                    active_count: 3,
                    bytes: 4 * 1024 * 1024,
                    reclaimable_bytes: 3 * 1024 * 1024,
                    cleanable: false,
                }],
                diagnostics: Vec::new(),
            }),
            &tx,
        );

        assert_eq!(app.visible_len(), 1);
        assert!(app.focused_native_index().is_some());
        let output = render_text(&mut app, 100, 24);
        assert!(output.contains("Docker images"), "{output}");
        assert!(output.contains("3.0 MiB reported by Docker"), "{output}");
        assert!(output.contains("Inspection only"), "{output}");
        assert!(!output.contains("space select"), "{output}");
        assert!(!output.contains("d delete"), "{output}");

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &tx,
        );
        assert!(app.selected.is_empty());
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
            &tx,
        );
        assert_eq!(app.phase, Phase::Ready);
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|(message, _)| message.contains("docker clean --unused-images"))
        );
    }

    #[test]
    fn docker_build_cache_is_selectable_and_always_confirmed() {
        let mut app = test_app(options());
        app.phase = Phase::Ready;
        let (tx, _rx) = mpsc::channel();
        let resource = NativeResource {
            provider: "docker".to_owned(),
            scope: "daemon".to_owned(),
            kind: "docker-build-cache".to_owned(),
            label: "Docker build cache".to_owned(),
            total_count: 12,
            active_count: 3,
            bytes: 4 * 1024 * 1024,
            reclaimable_bytes: 3 * 1024 * 1024,
            cleanable: true,
        };
        app.handle_worker(
            WorkerMessage::NativeInspected(NativeReport {
                provider: "docker".to_owned(),
                available: true,
                resources: vec![resource.clone()],
                diagnostics: Vec::new(),
            }),
            &tx,
        );

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &tx,
        );
        assert!(app.selected_native.contains("docker-build-cache"));
        let selected = render_text(&mut app, 100, 24);
        assert!(selected.contains("1 selected"), "{selected}");
        assert!(selected.contains("d prune"), "{selected}");

        app.handle_worker(
            WorkerMessage::Review {
                candidates: Vec::new(),
                native: Some(Ok(resource)),
                confirmed: false,
            },
            &tx,
        );
        assert_eq!(app.phase, Phase::Confirming);
        let confirmation = render_text(&mut app, 80, 24);
        assert!(
            confirmation.contains("Prune Docker build cache?"),
            "{confirmation}"
        );
        assert!(
            confirmation.contains("images, containers, and volumes stay untouched"),
            "{confirmation}"
        );
        assert!(confirmation.contains("download restore"), "{confirmation}");
        assert!(confirmation.contains("d / y"), "{confirmation}");
    }

    #[test]
    fn project_scope_hides_daemon_storage() {
        let mut app = test_app(options());
        app.native_resources.push(NativeResource {
            provider: "docker".to_owned(),
            scope: "daemon".to_owned(),
            kind: "docker-images".to_owned(),
            label: "Docker images".to_owned(),
            total_count: 1,
            active_count: 0,
            bytes: 1024,
            reclaimable_bytes: 1024,
            cleanable: false,
        });
        app.view_scope = ViewScope::Project;
        app.rebuild_visible();

        assert!(app.visible_native.is_empty());
        app.view_scope = ViewScope::Global;
        app.rebuild_visible();
        assert_eq!(app.visible_native.len(), 1);
    }

    #[test]
    fn layouts_render_at_minimum_standard_and_wide_sizes() {
        let (_temp, _target, mut app) = project_app();
        let minimum = render_text(&mut app, 58, 16);
        assert!(minimum.contains("Storage"));
        assert!(minimum.contains("d delete"));
        assert!(!minimum.contains("Inspect"));

        let standard = render_text(&mut app, 80, 24);
        assert!(standard.contains("Storage"));
        assert!(standard.contains("Inspect"));

        let wide = render_text(&mut app, 140, 40);
        assert!(wide.contains("Storage"));
        assert!(wide.contains("Inspect"));
        assert!(wide.contains("Space select"));
        assert!(wide.contains("d delete"));
    }

    #[test]
    fn scanning_header_states_the_status_once() {
        let mut app = test_app(options());
        let output = render_text(&mut app, 80, 24).to_ascii_lowercase();

        assert_eq!(output.matches("scanning").count(), 1, "{output}");
    }

    #[test]
    fn minimum_size_help_keeps_every_command_visible() {
        let mut app = test_app(options());
        app.phase = Phase::Ready;
        app.show_help = true;

        let output = render_text(&mut app, 58, 16);

        for expected in [
            "Keyboard",
            "Up/Down j/k",
            "Select and move down",
            "Select/unselect visible",
            "Delete selection or focused item",
            "Cycle scope",
            "Cycle sort",
            "Press ? or Esc to close",
        ] {
            assert!(output.contains(expected), "missing {expected:?}\n{output}");
        }
    }

    #[test]
    fn plain_ascii_mode_has_no_color_or_unicode_only_glyphs() {
        let (_temp, _target, mut app) = project_app();
        app.ui = UiPreferences::from_values(true, Some("dumb"), None, Some("C"), true, true);
        let buffer = render_buffer(&mut app, 80, 24);
        let mut output = String::new();
        for y in 0..24 {
            for x in 0..80 {
                output.push_str(buffer[(x, y)].symbol());
            }
            output.push('\n');
        }

        for glyph in ["◉", "●", "›", "×", "◐", "◓", "◑", "◒", "…", "·", "↑", "↓"]
        {
            assert!(!output.contains(glyph), "found unicode glyph {glyph:?}");
        }
        assert!(
            buffer
                .content()
                .iter()
                .all(|cell| cell.fg == Color::Reset && cell.bg == Color::Reset),
            "plain mode emitted terminal colors"
        );
    }

    fn press(app: &mut App, code: KeyCode) {
        let (tx, _rx) = mpsc::channel();
        handle_key(app, KeyEvent::new(code, KeyModifiers::NONE), &tx);
    }

    #[test]
    fn header_splits_the_total_and_drops_what_does_not_fit() {
        let (_temp, _target, mut app) = project_app();
        let mut scan_only = app.candidates[0].clone();
        scan_only.path = PathBuf::from("/elsewhere/repository");
        scan_only.bytes = 3 * 1024 * 1024;
        scan_only.cleanable = false;
        let mut old = scan_only.clone();
        old.path = PathBuf::from("/elsewhere/old");
        old.bytes = 5 * 1024 * 1024;
        old.cleanable = true;
        old.protected = false;
        old.age_days = Some(30);
        let mut recent = old.clone();
        recent.path = PathBuf::from("/elsewhere/recent");
        recent.bytes = 2 * 1024 * 1024;
        recent.age_days = Some(1);
        app.candidates = vec![scan_only, old, recent];
        app.rebuild_visible();
        app.warnings = vec!["one".to_owned(), "two".to_owned()];

        let header = |app: &mut App, width| {
            let text = render_text(app, width, 24);
            text.lines().take(2).collect::<String>()
        };
        let wide = header(&mut app, 140);
        for part in [
            "3 caches",
            "10.0 MiB apparent",
            "5.0 MiB cleanable",
            "2.0 MiB recent",
            "3.0 MiB scan-only",
            "2 warnings (w)",
        ] {
            assert!(wide.contains(part), "missing {part:?}\n{wide}");
        }
        let standard = header(&mut app, 80);
        assert!(standard.contains("5.0 MiB cleanable"), "{standard}");
        assert!(standard.contains("2 warnings (w)"), "{standard}");
        assert!(!standard.contains("scan-only"), "{standard}");
        let narrow = header(&mut app, 58);
        assert!(narrow.contains("2 warnings (w)"), "{narrow}");
        for width in 76..140 {
            let line = header(&mut app, width);
            let shown = line.trim_end();
            assert!(
                ["cleanable", "apparent", "recent", "scan-only", "(w)"]
                    .iter()
                    .any(|end| shown.trim_end_matches('─').trim_end().ends_with(end)),
                "a part is cut off at width {width}: {shown}"
            );
        }
    }

    #[test]
    fn a_nested_cache_is_not_counted_twice_in_a_selection() {
        let (_temp, _target, mut app) = project_app();
        app.candidates[0].bytes = 5 * 1024 * 1024;
        app.candidates[0].allocated_bytes = 6 * 1024 * 1024;
        let mut inner = app.candidates[0].clone();
        inner.path = inner.path.join("debug/incremental");
        inner.bytes = 2 * 1024 * 1024;
        inner.allocated_bytes = 2 * 1024 * 1024;
        app.candidates[0].exclusive_bytes = Some(3 * 1024 * 1024);
        inner.exclusive_bytes = Some(1024 * 1024);
        app.candidates.push(inner);
        app.rebuild_visible();

        press(&mut app, KeyCode::Char('a'));
        assert_eq!(app.selected.len(), 2);
        assert_eq!(app.selected_bytes(), 5 * 1024 * 1024);

        app.pending_delete = app.selected_candidates();
        app.phase = Phase::Confirming;
        let modal = render_text(&mut app, 140, 40);
        assert!(modal.contains("frees at least 3.0 MiB"), "{modal}");

        app.pending_delete[0].exclusive_bytes = None;
        let modal = render_text(&mut app, 140, 40);
        assert!(modal.contains("6.0 MiB allocated"), "{modal}");
        assert!(!modal.contains("8.0 MiB"), "{modal}");
    }

    #[test]
    fn a_cache_goes_with_the_one_around_it() {
        let (_temp, target, mut app) = project_app();
        let target = target.canonicalize().unwrap();
        let mut inner = app.candidates[0].clone();
        inner.path = target.join("debug/incremental");
        app.candidates.push(inner.clone());
        app.rebuild_visible();
        press(&mut app, KeyCode::Char('a'));

        assert_eq!(app.selected.len(), 2);
        let details = render_text(&mut app, 140, 40);
        assert!(!details.contains("delete 2"), "{details}");
        assert!(details.contains("1 selected"), "{details}");

        app.pending_delete = app.selected_candidates();
        app.phase = Phase::Confirming;
        let modal = render_text(&mut app, 100, 30);
        assert!(modal.contains("Delete cargo-target?"), "{modal}");

        let filesystem = clean_candidates(&app.selected_candidates(), false);
        assert_eq!(filesystem.cleaned_paths, [target]);
        app.phase = Phase::Cleaning;
        let (tx, _rx) = mpsc::channel();
        app.handle_worker(
            WorkerMessage::Clean {
                filesystem,
                native: Box::new(None),
            },
            &tx,
        );
        assert!(app.candidates.is_empty());
        assert!(app.selected.is_empty());
        app.handle_worker(WorkerMessage::ScanMeasured(inner), &tx);
        assert!(app.candidates.is_empty(), "a late result came back");
    }

    #[test]
    fn a_warning_longer_than_the_window_can_be_read_to_its_end() {
        let mut app = test_app(options());
        app.phase = Phase::Ready;
        app.warnings = vec![format!("/{}: permission denied", "deep/".repeat(200))];
        press(&mut app, KeyCode::Char('w'));
        assert!(!render_text(&mut app, 58, 16).contains("permission denied"));
        for _ in 0..10 {
            press(&mut app, KeyCode::PageDown);
            render_text(&mut app, 58, 16);
        }
        let end = render_text(&mut app, 58, 16);
        assert!(end.contains("permission denied"), "{end}");
    }

    #[test]
    fn wrapped_rows_keep_every_character_within_the_width() {
        for text in [
            "",
            "a b",
            "one two three four",
            "/no/spaces/in/this/path",
            "日本語のパス x",
            "/aaa bbb界/file",
        ] {
            for width in 2..12 {
                let rows = wrap_rows(text, width);
                assert_eq!(rows.concat(), text);
                for row in rows {
                    assert!(
                        Span::raw(row.trim_end()).width() <= width,
                        "{row:?} at {width}"
                    );
                }
            }
        }
        assert_eq!(wrap_rows("one two three", 8), ["one two ", "three"]);
    }

    #[test]
    fn warnings_open_during_and_after_a_scan() {
        let mut app = test_app(options());
        app.warnings = (1..=40).map(|n| format!("reason number {n}")).collect();
        for phase in [Phase::Scanning, Phase::Ready] {
            app.phase = phase;
            press(&mut app, KeyCode::Char('w'));
            let open = render_text(&mut app, 58, 16);
            assert!(open.contains("Warnings (40)"), "{open}");
            assert!(open.contains("1. reason number 1 "), "{open}");
            assert!(open.contains("Esc close"), "{open}");
            for _ in 0..100 {
                press(&mut app, KeyCode::Down);
            }
            let end = render_text(&mut app, 58, 16);
            assert!(end.contains("40. reason number 40"), "{end}");
            press(&mut app, KeyCode::Up);
            assert!(render_text(&mut app, 58, 16).contains("39. reason number 39"));
            press(&mut app, KeyCode::Esc);
            assert!(!app.should_quit);
            assert!(!render_text(&mut app, 58, 16).contains("Warnings (40)"));
        }

        app.warnings.clear();
        press(&mut app, KeyCode::Char('w'));
        assert!(render_text(&mut app, 80, 24).contains("no warnings"));
    }

    #[test]
    fn an_entry_in_use_names_the_reason_and_cannot_be_selected() {
        let (_temp, target, mut app) = project_app();
        app.candidates[0].cleanable = false;
        app.candidates[0].scan_only_reason = Some("pinned by /p/rust-toolchain.toml".to_owned());

        let output = render_text(&mut app, 140, 40);
        assert!(output.contains("pinned by"), "{output}");
        assert!(output.contains("Kept, cannot be deleted now"), "{output}");
        assert!(!output.contains("Restore"), "{output}");
        assert!(!output.contains("shared or cloned"), "{output}");
        for key in [' ', 'a', 'd'] {
            press(&mut app, KeyCode::Char(key));
            assert!(app.selected.is_empty(), "{key:?} selected it");
            assert_eq!(app.phase, Phase::Ready);
        }
        assert!(target.exists());
    }

    #[test]
    fn details_keep_the_action_at_every_size_that_shows_them() {
        let (_temp, _target, mut app) = project_app();
        let candidate = &mut app.candidates[0];
        candidate.kind = "xcode-simulator-runtime".to_owned();
        candidate.age_days = Some(1);
        candidate.protection_note =
            Some("superseded by the newer runtime 26.5 of the same platform".to_owned());
        for cleanable in [true, false] {
            app.candidates[0].cleanable = cleanable;
            app.candidates[0].scan_only_reason =
                (!cleanable).then(|| "simulator device iPhone 17 Pro is booted".to_owned());
            for (width, height) in [(80, 24), (100, 24), (110, 24), (140, 40)] {
                let output = render_text(&mut app, width, height);
                assert!(output.contains("Inspect"), "{width}x{height}\n{output}");
                assert!(output.contains("Action"), "{width}x{height}\n{output}");
                assert!(output.contains("Allocated "), "{width}x{height}\n{output}");
                if !cleanable {
                    assert!(output.contains("booted"), "{width}x{height}\n{output}");
                    assert!(!output.contains("Safe"), "{width}x{height}\n{output}");
                }
            }
        }
        let tall = render_text(&mut app, 140, 40);
        assert!(tall.contains("Age       1 day "), "{tall}");
        assert!(tall.contains("xcode-simulator-runtime 1d"), "{tall}");
    }

    #[test]
    fn a_location_that_does_not_fit_keeps_its_end() {
        let (_temp, _target, mut app) = project_app();
        app.candidates[0].path =
            PathBuf::from(format!("/work/{}/service/target", "deep/".repeat(40)));
        app.candidates[0].kind = "jetbrains-plugin-verifier-cache".to_owned();
        for (width, height) in [(58, 16), (80, 24), (100, 24), (140, 40)] {
            for unicode in [true, false] {
                app.ui.unicode = unicode;
                let output = render_text(&mut app, width, height);
                let row = output.lines().find(|line| line.contains("64 B  ")).unwrap();
                let edge = if unicode { "│" } else { "|" };
                assert!(
                    row.contains(&format!("vice/target{edge}")),
                    "{width}x{height}\n{output}"
                );
                let marker = if unicode { "…" } else { "..." };
                assert!(row.contains(marker), "{width}x{height}\n{output}");
            }
        }
        let wide = render_text(&mut app, 200, 40);
        assert!(wide.contains(" jetbrains-plugin-verifier-cache "), "{wide}");
    }

    #[test]
    fn a_share_is_never_rounded_to_nothing_or_everything() {
        for (bytes, total, expected) in [
            (0, 0, "0%"),
            (0, 9, "0%"),
            (3, 24_000, "<1%"),
            (1, 3, "33%"),
            (23_999, 24_000, ">99%"),
            (9, 9, "100%"),
        ] {
            assert_eq!(share_text(bytes, total), expected, "{bytes}/{total}");
        }
    }

    #[test]
    fn the_longest_size_fits_every_table() {
        let (_temp, _target, mut app) = project_app();
        app.candidates[0].bytes = 1024 * 1024 * 1024 - 100 * 1024;
        for (width, height) in [(58, 16), (80, 24), (100, 24), (140, 40)] {
            let output = render_text(&mut app, width, height);
            assert!(
                output.contains(" 1023.9 MiB  "),
                "{width}x{height}\n{output}"
            );
        }
    }

    #[test]
    fn a_footer_message_that_does_not_fit_is_marked() {
        let mut app = test_app(options());
        app.phase = Phase::Ready;
        app.native_inspecting = false;
        app.native_status =
            Some("Docker is not installed or is not available on PATH for this user".to_owned());
        app.toast = Some(("word ".repeat(30), Instant::now()));
        let output = render_text(&mut app, 58, 16);
        for start in ["  Docker is not", "word word"] {
            let line = output.lines().find(|line| line.contains(start)).unwrap();
            assert!(line.trim_end().ends_with('…'), "{line}");
        }
    }

    #[test]
    fn the_confirmation_shows_its_keys_on_the_last_row_at_every_size() {
        let (_temp, _targets, mut app) = two_project_app();
        press(&mut app, KeyCode::Char('a'));
        press(&mut app, KeyCode::Char('d'));
        assert_eq!(app.phase, Phase::Confirming);
        app.pending_delete[0].network_restore = true;
        app.pending_delete[0].scope = CacheScope::Global;
        for (width, height) in [(58, 16), (80, 24), (140, 40)] {
            let output = render_text(&mut app, width, height);
            let rows: Vec<&str> = output.lines().collect();
            let title = rows
                .iter()
                .position(|row| row.contains("Confirm delete"))
                .unwrap();
            let keys = rows.iter().position(|row| row.contains("n / Esc")).unwrap();
            assert!(keys > title, "{output}");
            assert!(rows[keys + 1].contains("╰──"), "{output}");
            assert!(output.contains("download restore"), "{output}");
            assert!(output.contains("removal"), "{output}");
        }
    }

    #[test]
    fn ascii_mode_shows_no_other_glyphs_in_messages_and_help() {
        let (_temp, _target, mut app) = project_app();
        app.ui.unicode = false;
        app.toast = Some(("Deleted cache · 64 B apparent".to_owned(), Instant::now()));
        let output = render_text(&mut app, 100, 24);
        assert!(output.contains("Deleted cache | 64 B apparent"), "{output}");
        assert!(output.is_ascii(), "{output}");
        app.toast = None;
        app.selected.insert(app.candidates[0].path.clone());
        let mut kept = app.candidates[0].clone();
        kept.path = PathBuf::from("/elsewhere/kept");
        kept.cleanable = false;
        app.candidates.push(kept);
        app.rebuild_visible();
        let output = render_text(&mut app, 140, 40);
        assert!(output.contains(" +  64 B "), "{output}");
        assert!(output.contains(" x  64 B "), "{output}");
        assert!(output.is_ascii(), "{output}");
        app.show_help = true;
        let output = render_text(&mut app, 140, 40);
        assert!(output.contains("Up/Down"), "{output}");
        assert!(output.is_ascii(), "{output}");
    }

    #[test]
    fn the_footer_offers_only_keys_that_act_on_the_focused_row() {
        let (_temp, targets, mut app) = two_project_app();
        app.candidates[0].cleanable = false;
        let focus = |app: &mut App, index: usize| {
            let path = app.candidates[index].path.clone();
            while app.focused_path().as_ref() != Some(&path) {
                app.cursor = (app.cursor + 1) % app.candidates.len();
            }
        };
        for phase in [Phase::Ready, Phase::Scanning] {
            app.phase = phase;
            focus(&mut app, 0);
            let footer = |app: &mut App| {
                let output = render_text(app, 120, 24);
                output
                    .lines()
                    .rev()
                    .find(|line| line.contains("move"))
                    .unwrap()
                    .to_owned()
            };
            let kept = footer(&mut app);
            assert!(!kept.contains("select"), "{kept}");
            assert!(!kept.contains("delete"), "{kept}");
            focus(&mut app, 1);
            let cleanable = footer(&mut app);
            assert!(cleanable.contains("select"), "{cleanable}");
            assert!(cleanable.contains("delete"), "{cleanable}");
            focus(&mut app, 0);
            app.selected.insert(app.candidates[1].path.clone());
            let batch = footer(&mut app);
            assert!(batch.contains("delete"), "{batch}");
            app.selected.clear();
        }
        assert!(targets.iter().all(|target| target.exists()));
    }

    #[test]
    fn the_footer_shows_only_whole_shortcuts_at_every_width() {
        let (_temp, _targets, mut app) = two_project_app();
        let line = |app: &App, width: u16| footer_shortcuts(app, width).to_string();
        for unicode in [true, false] {
            app.ui.unicode = unicode;
            for phase in [Phase::Ready, Phase::Scanning] {
                app.phase = phase;
                let everything = line(&app, 200);
                for width in 58..=200 {
                    let shown = line(&app, width);
                    assert!(
                        Span::raw(shown.as_str()).width() <= width as usize,
                        "{width}: {shown}"
                    );
                    assert!(shown.contains("  d delete"), "{width}: {shown}");
                    assert!(shown.ends_with("  ? help") || shown.ends_with("  q quit"));
                    let mut rest = everything.as_str();
                    for shortcut in shown.split("  ").filter(|part| !part.is_empty()) {
                        let at = rest.find(shortcut).unwrap_or_else(|| {
                            panic!("{width}: {shortcut:?} is not a whole shortcut in {shown}")
                        });
                        rest = &rest[at + shortcut.len()..];
                    }
                }
            }
        }
    }

    #[test]
    fn the_footer_names_no_keys_while_a_dialog_takes_them() {
        let (_temp, _targets, mut app) = two_project_app();
        app.phase = Phase::Ready;
        assert!(footer_shortcuts(&app, 120).width() > 0);
        app.show_help = true;
        assert_eq!(footer_shortcuts(&app, 120).width(), 0);
        app.show_help = false;
        app.open_warning = Some(0);
        assert_eq!(footer_shortcuts(&app, 120).width(), 0);
        app.open_warning = None;
        for phase in [Phase::Confirming, Phase::Cleaning, Phase::Failed] {
            app.phase = phase;
            assert_eq!(footer_shortcuts(&app, 120).width(), 0);
        }
    }

    #[test]
    fn a_scan_of_one_scope_is_titled_and_kept_that_way() {
        for (scope, label) in [
            (ScopeFilter::Project, "Project"),
            (ScopeFilter::Global, "Global"),
        ] {
            let mut app = test_app(Options { scope, ..options() });
            app.phase = Phase::Ready;
            assert_eq!(app.view_scope.label(), label);
            assert!(!footer_shortcuts(&app, 200).to_string().contains("tab"));
            press(&mut app, KeyCode::Tab);
            assert_eq!(app.view_scope.label(), label);
            let (message, _) = app.toast.as_ref().unwrap();
            assert_eq!(
                message,
                &format!("Only {} caches were scanned", label.to_lowercase())
            );
        }
        let mut app = test_app(options());
        app.phase = Phase::Ready;
        assert_eq!(app.view_scope, ViewScope::All);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.view_scope, ViewScope::Project);
    }

    #[test]
    fn typing_a_filter_keeps_the_cursor_and_whole_hints_visible() {
        let mut app = test_app(options());
        app.phase = Phase::Ready;
        app.editing_filter = true;
        for length in [0, 5, 12, 40, 90] {
            app.query = format!("{}Z", "q".repeat(length));
            let output = render_text(&mut app, 58, 16);
            let line = output
                .lines()
                .rev()
                .find(|line| line.contains("FILTER"))
                .unwrap()
                .trim_end();
            assert!(line.contains("Z█"), "{line}");
            assert!(
                ["Z█", "apply", "close", "clear"]
                    .iter()
                    .any(|end| line.ends_with(end)),
                "{line}"
            );
        }
    }

    #[test]
    fn removal_is_named_after_what_it_removes() {
        assert_eq!(removal_verb(true, false), "delete");
        assert_eq!(removal_verb(false, true), "prune");
        assert_eq!(removal_verb(true, true), "clean");

        let (_temp, _targets, mut app) = two_project_app();
        app.phase = Phase::Ready;
        assert_eq!(app.removal_hint(), "d delete");
        app.selected.insert(app.focused_path().unwrap());
        assert_eq!(app.removal_hint(), "d delete");
        app.selected_native.insert("docker-build-cache".to_owned());
        assert_eq!(app.removal_hint(), "d clean 2");
        app.selected.clear();
        assert_eq!(app.removal_hint(), "d prune 1");
    }

    #[test]
    fn deleting_in_an_empty_view_does_not_ask_to_wait_for_sizing() {
        let mut app = test_app(options());
        app.phase = Phase::Ready;
        press(&mut app, KeyCode::Char('d'));
        let (message, _) = app.toast.as_ref().unwrap();
        assert_eq!(message, "No deletable caches in this view");
    }

    #[test]
    fn help_keeps_its_closing_hint_at_every_size() {
        let mut app = test_app(options());
        app.phase = Phase::Ready;
        app.show_help = true;
        let output = render_text(&mut app, 140, 40);
        assert!(output.contains("Docker build cache asks first"), "{output}");
        for width in 72..=82 {
            let output = render_text(&mut app, width, 24);
            assert!(
                !output.contains("scan-only") || output.contains("Docker build cache asks first"),
                "{width}\n{output}"
            );
        }
        for (width, height) in [(58, 16), (80, 16), (80, 18), (80, 19), (140, 40)] {
            let output = render_text(&mut app, width, height);
            for expected in ["Press ? or Esc to close", "Quit", "warnings"] {
                let expected = if expected == "warnings" && output.contains("could not check") {
                    "could not check"
                } else {
                    expected
                };
                assert!(
                    output.contains(expected),
                    "missing {expected:?} at {width}x{height}\n{output}"
                );
            }
        }
    }
}
