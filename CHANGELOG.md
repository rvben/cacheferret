# Changelog

All notable changes to CacheFerret are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and releases use
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.9](https://github.com/rvben/cacheferret/compare/v0.5.8...v0.5.9) - 2026-12-22

### Added

- **catalog**: recognize pnpm metadata and Corepack caches (#2) by [@simonvanlierde](https://github.com/simonvanlierde) ([b7adc74](https://github.com/rvben/cacheferret/commit/b7adc7480dbe390e190fb3c5286a30eb3117529b))
- **catalog**: recognize rumdl and mise caches (#1) by [@simonvanlierde](https://github.com/simonvanlierde) ([c56b00e](https://github.com/rvben/cacheferret/commit/c56b00e8f927b97144a133d6d32279ccca90650a))

## [0.5.8](https://github.com/rvben/cacheferret/compare/v0.5.7...v0.5.8) - 2026-12-22

### Changed

- The text output of `scan` and `catalog` spells scopes `project` and `global`,
  the way `--scope` and the JSON output do. Scripts that match the capitalized
  names need to allow for it.

### Fixed

- **tui**: keep every footer, dialog and table readable at any size ([14afe4f](https://github.com/rvben/cacheferret/commit/14afe4fd9ab20fe9c06e00c449346feae03482f6))
- use correct counts, scopes and totals in the command output ([626e462](https://github.com/rvben/cacheferret/commit/626e462592041811d8815a180ed9525aa370efe5))
- say why simulator storage is kept and ask simctl for each list once ([9a51ac5](https://github.com/rvben/cacheferret/commit/9a51ac54ab8f7c19456c2458d2e592c9f0ef8afd))

## [0.5.7](https://github.com/rvben/cacheferret/compare/v0.5.6...v0.5.7) - 2026-12-22

### Changed

- The text output of `scan` and `clean --dry-run` has a `FREES` column. Scripts
  that split that output on tabs need to allow for it; JSON output only gains
  fields.

### Added

- show how much a deletion frees at the least ([4ab0292](https://github.com/rvben/cacheferret/commit/4ab02922738fe08e9afcfb16b4b28c18b76541df))
- find more JavaScript, Python, Go and native build caches ([6a62ddc](https://github.com/rvben/cacheferret/commit/6a62ddcdc7b1168ea24b10a0841e1320411be22f))
- find npx, Homebrew, Trivy and Hugging Face caches ([28a4d05](https://github.com/rvben/cacheferret/commit/28a4d0597adfceb4bc9f6ca558ebdd44c8b7147c))
- split sizes by what can be deleted and explain warnings ([19c7de7](https://github.com/rvben/cacheferret/commit/19c7de729405bf0c796ec6f02f73663a24bb1c81))

### Fixed

- never delete scan-only caches from the interactive view ([9d55e35](https://github.com/rvben/cacheferret/commit/9d55e3514a6eb26cd9985f25d9d61db2d74fcab0))
- ignore relative XDG_CACHE_HOME and XDG_DATA_HOME ([595d360](https://github.com/rvben/cacheferret/commit/595d360aa348abdcc5ce09a08547724bb73dc39f))
- keep the unstaged changes that prek saves ([3be2e58](https://github.com/rvben/cacheferret/commit/3be2e584f4ff77239006ea33b00d21bbe3721e64))
- **schema**: start every example with its command ([db538aa](https://github.com/rvben/cacheferret/commit/db538aabb299adc6040e7598ab40d0a39f872fc9))
- keep Rust toolchains that projects pin and scan in parallel ([6c1247a](https://github.com/rvben/cacheferret/commit/6c1247a6b5699d17d7bde1c5efa32bb0ec882a4f))
- release Cargo build locks as soon as a deletion ends ([2bb611c](https://github.com/rvben/cacheferret/commit/2bb611c7bd6cf10c7fb41a1c291df990611484f8))

## [0.5.6](https://github.com/rvben/cacheferret/compare/v0.5.5...v0.5.6) - 2026-10-19

### Added

- clean Cargo incremental caches, superseded simulator runtimes and unused Docker images ([c9921eb](https://github.com/rvben/cacheferret/commit/c9921ebc0bd736caf603f130895368b75025d9f9))

## [0.5.5](https://github.com/rvben/cacheferret/compare/v0.5.4...v0.5.5) - 2026-10-18

### Fixed

- **docker**: sync before trimming the Colima data disk ([afa9905](https://github.com/rvben/cacheferret/commit/afa9905d3eab683acf6598e1bd5a2eca2cfdc8cf))

## [0.5.4](https://github.com/rvben/cacheferret/compare/v0.5.3...v0.5.4) - 2026-10-16

### Added

- **tui**: inspect Docker in the background and delete without remeasuring ([582b1ce](https://github.com/rvben/cacheferret/commit/582b1cedead54de55f60404508ede30509e09081))

## [0.5.3](https://github.com/rvben/cacheferret/compare/v0.5.2...v0.5.3) - 2026-10-16

### Added

- **xcode**: offer unused simulator devices and runtimes and remove them with simctl ([c896bc2](https://github.com/rvben/cacheferret/commit/c896bc2bfde5beaab819f2de300bd913e5b0fe0c))
- **rust**: offer unused rustup toolchains and remove them with rustup ([4c58836](https://github.com/rvben/cacheferret/commit/4c58836eded8e2cc0fec7264d7db546435b21d74))
- **catalog**: add Xcode DeviceSupport symbol caches ([57e8c49](https://github.com/rvben/cacheferret/commit/57e8c49e01af31b2cf18753527667654c5382fda))

### Fixed

- **docker**: trim the Colima data disk after a build-cache prune ([2ce066b](https://github.com/rvben/cacheferret/commit/2ce066b26ba863b4a39e810c5891b0016e6d4dcc))

## [0.5.2](https://github.com/rvben/cacheferret/compare/v0.5.1...v0.5.2) - 2026-08-31

### Added

- Playwright browser downloads, JetBrains Plugin Verifier downloads, and
  pre-commit/prek hook environments are now recognized as rebuildable global
  caches.

### Fixed

- macOS temporary-storage discovery now recognizes Go build caches and Xcode
  DerivedData by their filesystem structure, even when automation gives them
  unconventional names.
- Valid `CACHEDIR.TAG` roots are now discovered inside any owned temporary tree,
  not only trees that also look like project workspaces.
- Read-only Go module cache directories are made owner-writable only after an
  ownership check, allowing verified module caches to be removed completely.

## [0.5.1](https://github.com/rvben/cacheferret/compare/v0.5.0...v0.5.1) - 2026-08-31

### Fixed

- Valid `CACHEDIR.TAG` caches nested inside macOS temporary workspaces are now
  discovered and aged independently instead of inheriting the parent
  workspace's scan-only protection.

## [0.5.0](https://github.com/rvben/cacheferret/compare/v0.4.2...v0.5.0) - 2026-08-27

### Added

- TUI scans now show recognized caches as soon as they are discovered and
  replace sizing rows with current measurements as background work completes.
- A private warm-start scan index shows previously known paths immediately,
  prioritizes their fresh measurement, and never allows stale data to authorize
  cleanup.
- Docker storage inspection now reports images, containers, volumes, and build
  cache as separate daemon-scoped resources in the CLI, JSON, schema, and TUI.
- Ordinary Docker build cache can now be selected in the TUI or pruned with
  `cacheferret docker clean` after a fresh preview and mandatory confirmation.
  Images, containers, volumes, broad system prune, and `builder prune --all`
  remain outside the cleanup boundary.
- Post-release smoke tests now install and execute the exact published version
  from GitHub archives, crates.io, PyPI, and Homebrew on native Intel/ARM macOS
  and Linux runners.
- A native cleanup adapter contract now defines when daemon and package-manager
  pruning is safer than direct directory deletion, beginning with Docker.

### Fixed

- Warm-start rows keep their unavailable action explanation visible in compact
  layouts until fresh measurement makes selection safe.
- The Homebrew formula now uses Homebrew's architecture-aware DSL so ARM Linux
  selects its published native archive instead of being rejected as unsupported.

## [0.4.2](https://github.com/rvben/cacheferret/compare/v0.4.1...v0.4.2) - 2026-08-26

### Changed

- Vership now updates durable documentation version references inside each
  release commit and refuses to tag until all GitHub publishing secrets exist.
- GitHub workflows now use current Node 24 action releases and run strict lint,
  Linux end-to-end safety, packaging, and crate checks before publication.

### Fixed

- Registry and Homebrew jobs now fail closed instead of reporting success while
  silently skipping publication when credentials are absent.

## [0.4.1](https://github.com/rvben/cacheferret/compare/v0.4.0...v0.4.1) - 2026-08-26

### Fixed

- Linux builds now use a platform-correct `statvfs` block-count conversion, and
  the Linux end-to-end suite recognizes the expanded cleanup size columns.

## [0.4.0](https://github.com/rvben/cacheferret/compare/v0.3.1...v0.4.0) - 2026-08-26

### Added

- Allocated-block estimates alongside apparent directory sizes in scans,
  confirmations, dry runs, cleanup summaries, TUI details, and JSON output.
- Per-filesystem before/after free-space measurements for completed cleanups,
  including signed net deltas and explicit multi-filesystem reporting.

### Changed

- Hard-linked files are counted once during tree measurement.
- Storage copy now distinguishes apparent size, allocated-block estimates, and
  observed disk-free changes without claiming APFS shared blocks were reclaimed.

### Fixed

- clispec command examples now contain arguments relative to their command, so
  automated conformance checks execute valid invocations instead of duplicating
  the command name.

## [0.3.1](https://github.com/rvben/cacheferret/compare/v0.3.0...v0.3.1) - 2026-08-25

### Fixed

- Removed the unsupported `--locked` argument from the PyPI source-distribution
  job so current Maturin releases can build and publish the sdist.

## [0.3.0](https://github.com/rvben/cacheferret/compare/v0.2.1...v0.3.0) - 2026-08-25

### Added

- Conservative macOS temporary-storage discovery for abandoned Chrome
  code-signing clones, recognized developer build caches under `/private/tmp`,
  and large temporary project workspaces.
- Scan-only reporting for temporary workspaces that may contain unique work,
  plus final change detection before deleting volatile temporary caches.
- An explicit TUI override for individually selected scan-only entries, with a
  mandatory confirmation and final safety revalidation.
- Truthful TUI cleanup wording and an APFS-clone size warning, avoiding a claim
  that apparent directory size equals physically reclaimed disk space.

## [0.2.1](https://github.com/rvben/cacheferret/compare/v0.2.0...v0.2.1) - 2026-08-18

### Added

- Fast TUI batch selection with `Space` to toggle and advance, `a` to toggle all
  visible deletable caches, and `d` to delete the selection with one proportional
  confirmation.

### Fixed

- Removed the duplicated scanning status from the TUI header.

## [0.2.0] - 2026-08-18

### Added

- A responsive, keyboard-first TUI with background scanning, filtering, sorting,
  scope views, detailed cache inspection, direct `d`-key deletion, and compact
  confirmation for risky targets.
- Adaptive truecolor, 256-color, no-color, ASCII, and reduced-motion terminal
  modes, with rendering regressions and PTY lifecycle coverage on macOS and Linux.
- Native PyPI wheels, so the same executable can be installed with
  `pipx install cacheferret`.

### Changed

- Cache size and activity are remeasured in the background whenever `d` is
  pressed, so confirmation decisions use current filesystem state.
- Ratatui and Crossterm were upgraded to their current release lines, removing
  the obsolete `paste` dependency and updating `lru` beyond its audited releases.

## [0.1.0] - 2026-08-17

### Added

- Read-only discovery and parallel sizing of developer caches on macOS and Linux.
- A closed catalog spanning 53 cache kinds across 17 ecosystems.
- Project, global, age, kind, pagination, and field-selection controls.
- Dry-run cleanup plans with per-target size and restore requirements.
- Interactive confirmation and explicit `--yes` automation support.
- Filesystem identity, containment, ownership-marker, and symlink safety checks.
- Scan-only policy for Maven and renv stores that may hold irreplaceable state.
- Structured JSON, stable errors, shell completions, and clispec.dev v0.3 introspection.
- Release archives for Intel and ARM macOS and Linux, plus Homebrew automation.
