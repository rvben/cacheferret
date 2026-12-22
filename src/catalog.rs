use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{CacheScope, CatalogEntry};

#[derive(Debug, Clone, Copy)]
pub(crate) struct ProjectKind {
    pub kind: &'static str,
    pub ecosystem: &'static str,
    pub network_restore: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct GlobalPath {
    pub path: PathBuf,
    /// Name shown instead of a path that does not say what the cache holds.
    pub label: Option<String>,
    pub kind: &'static str,
    pub ecosystem: &'static str,
    pub network_restore: bool,
    pub cleanable: bool,
    pub minimum_bytes: u64,
}

macro_rules! entry {
    ($kind:literal, $ecosystem:literal, $scope:ident, $description:literal, $network:literal) => {
        CatalogEntry {
            kind: $kind,
            ecosystem: $ecosystem,
            scope: CacheScope::$scope,
            description: $description,
            network_restore: $network,
            cleanable: true,
        }
    };
}

macro_rules! blocked_entry {
    ($kind:literal, $ecosystem:literal, $scope:ident, $description:literal, $network:literal) => {
        CatalogEntry {
            kind: $kind,
            ecosystem: $ecosystem,
            scope: CacheScope::$scope,
            description: $description,
            network_restore: $network,
            cleanable: false,
        }
    };
}

/// Supported cache kinds. This is deliberately a closed, reviewable safety catalog.
pub fn catalog() -> Vec<CatalogEntry> {
    vec![
        entry!(
            "cargo-target",
            "rust",
            Project,
            "Cargo target directory",
            false
        ),
        entry!(
            "cargo-incremental",
            "rust",
            Project,
            "Cargo incremental compilation cache inside a target directory",
            false
        ),
        entry!(
            "cargo-registry",
            "rust",
            Global,
            "Cargo downloaded crate archives",
            true
        ),
        entry!(
            "cargo-git",
            "rust",
            Global,
            "Cargo git dependency checkouts",
            true
        ),
        entry!(
            "python-venv",
            "python",
            Project,
            "Python virtual environment",
            true
        ),
        entry!(
            "python-bytecode",
            "python",
            Project,
            "Python __pycache__ bytecode",
            false
        ),
        entry!(
            "pytest-cache",
            "python",
            Project,
            "pytest result cache",
            false
        ),
        entry!(
            "mypy-cache",
            "python",
            Project,
            "mypy analysis cache",
            false
        ),
        entry!(
            "ruff-cache",
            "python",
            Project,
            "Ruff analysis cache",
            false
        ),
        entry!("tox-env", "python", Project, "tox environments", true),
        entry!("nox-env", "python", Project, "nox environments", true),
        entry!(
            "pip-cache",
            "python",
            Global,
            "pip download and wheel cache",
            true
        ),
        entry!("uv-cache", "python", Global, "uv package cache", true),
        entry!(
            "poetry-cache",
            "python",
            Global,
            "Poetry package cache; its virtual environments are not included",
            true
        ),
        entry!(
            "pre-commit-cache",
            "python",
            Global,
            "pre-commit and prek hook environments and downloads",
            true
        ),
        entry!(
            "node-modules",
            "javascript",
            Project,
            "Node dependency installation",
            true
        ),
        entry!(
            "next-build",
            "javascript",
            Project,
            "Next.js build output and cache",
            false
        ),
        entry!(
            "nuxt-build",
            "javascript",
            Project,
            "Nuxt generated project files and build output",
            false
        ),
        entry!(
            "sveltekit-build",
            "javascript",
            Project,
            "SvelteKit generated project files and build output",
            false
        ),
        entry!(
            "angular-cache",
            "javascript",
            Project,
            "Angular CLI build cache",
            false
        ),
        entry!(
            "turbo-cache",
            "javascript",
            Project,
            "Turborepo local task cache",
            false
        ),
        entry!(
            "parcel-cache",
            "javascript",
            Project,
            "Parcel build cache",
            false
        ),
        entry!(
            "npm-cache",
            "javascript",
            Global,
            "npm content-addressed cache",
            true
        ),
        entry!(
            "npx-cache",
            "javascript",
            Global,
            "Packages downloaded by npx, one entry per set of packages",
            true
        ),
        entry!(
            "pnpm-store",
            "javascript",
            Global,
            "pnpm package store",
            true
        ),
        entry!("bun-cache", "javascript", Global, "Bun package cache", true),
        entry!(
            "deno-cache",
            "javascript",
            Global,
            "Deno dependency cache",
            true
        ),
        entry!(
            "pnpm-cache",
            "javascript",
            Global,
            "pnpm metadata and dlx cache",
            true
        ),
        entry!(
            "corepack-cache",
            "javascript",
            Global,
            "Corepack package manager downloads",
            true
        ),
        entry!(
            "yarn-cache",
            "javascript",
            Global,
            "Yarn package cache",
            true
        ),
        entry!(
            "node-gyp-cache",
            "javascript",
            Global,
            "Node.js headers downloaded by node-gyp",
            true
        ),
        entry!(
            "electron-cache",
            "javascript",
            Global,
            "Electron downloaded releases",
            true
        ),
        entry!(
            "puppeteer-cache",
            "javascript",
            Global,
            "Puppeteer downloaded browsers",
            true
        ),
        entry!(
            "cypress-cache",
            "javascript",
            Global,
            "Cypress downloaded application versions",
            true
        ),
        entry!(
            "playwright-cache",
            "javascript",
            Global,
            "Playwright downloaded browsers",
            true
        ),
        entry!(
            "go-build-cache",
            "go",
            Global,
            "Go compiler build cache",
            false
        ),
        entry!(
            "golangci-lint-cache",
            "go",
            Global,
            "golangci-lint analysis cache",
            false
        ),
        entry!(
            "goimports-cache",
            "go",
            Global,
            "goimports module index",
            false
        ),
        entry!(
            "go-module-cache",
            "go",
            Global,
            "Go downloaded module cache",
            true
        ),
        entry!("gradle-build", "jvm", Project, "Gradle build output", false),
        entry!(
            "gradle-project-cache",
            "jvm",
            Project,
            "Per-project Gradle cache",
            false
        ),
        entry!(
            "maven-target",
            "jvm",
            Project,
            "Maven target directory",
            false
        ),
        entry!(
            "gradle-global-cache",
            "jvm",
            Global,
            "Shared Gradle caches",
            true
        ),
        entry!(
            "jetbrains-plugin-verifier-cache",
            "jvm",
            Global,
            "JetBrains Plugin Verifier downloaded plugins",
            true
        ),
        blocked_entry!(
            "maven-repository",
            "jvm",
            Global,
            "Local Maven repository (scan only; may contain unpublished artifacts)",
            true
        ),
        entry!(
            "dotnet-bin",
            "dotnet",
            Project,
            ".NET build binaries",
            false
        ),
        entry!(
            "dotnet-obj",
            "dotnet",
            Project,
            ".NET intermediate objects",
            false
        ),
        entry!(
            "nuget-packages",
            "dotnet",
            Global,
            "NuGet global packages",
            true
        ),
        entry!(
            "bundler-vendor",
            "ruby",
            Project,
            "Bundler vendored gems",
            true
        ),
        entry!(
            "gem-cache",
            "ruby",
            Global,
            "RubyGems package archives",
            true
        ),
        entry!(
            "composer-vendor",
            "php",
            Project,
            "Composer dependencies",
            true
        ),
        entry!(
            "composer-cache",
            "php",
            Global,
            "Composer package cache",
            true
        ),
        entry!(
            "swift-build",
            "swift",
            Project,
            "Swift Package Manager build output",
            false
        ),
        entry!(
            "swiftpm-cache",
            "swift",
            Global,
            "SwiftPM shared cache",
            true
        ),
        entry!(
            "cocoapods-cache",
            "swift",
            Global,
            "CocoaPods download cache",
            true
        ),
        entry!(
            "xcode-derived-data",
            "swift",
            Global,
            "Xcode DerivedData",
            false
        ),
        entry!(
            "xcode-device-support",
            "xcode",
            Global,
            "Xcode iOS, watchOS, tvOS and visionOS DeviceSupport symbols, one per device and OS build",
            false
        ),
        entry!(
            "rust-toolchain",
            "rust",
            Global,
            "Installed rustup toolchains other than the default, overrides and RUSTUP_TOOLCHAIN, removed with rustup",
            true
        ),
        entry!(
            "xcode-simulator-device",
            "xcode",
            Global,
            "Shut-down iOS, watchOS, tvOS and visionOS simulator devices holding at least 64 MiB, removed with simctl",
            false
        ),
        entry!(
            "xcode-simulator-runtime",
            "xcode",
            Global,
            "Installed simulator runtimes that simctl reports as deletable and whose devices are all shut down, removed with simctl",
            true
        ),
        entry!(
            "cmake-build",
            "cpp",
            Project,
            "CMake generated build tree",
            false
        ),
        entry!("ccache", "cpp", Global, "ccache compiler cache", false),
        entry!("sccache", "cpp", Global, "sccache compiler cache", false),
        entry!(
            "zig-project-cache",
            "zig",
            Project,
            "Zig project build cache",
            false
        ),
        entry!("zig-global-cache", "zig", Global, "Zig shared cache", true),
        entry!(
            "dart-tool",
            "dart",
            Project,
            "Dart and Flutter tool state",
            true
        ),
        entry!(
            "dart-build",
            "dart",
            Project,
            "Dart and Flutter build output",
            false
        ),
        entry!("pub-cache", "dart", Global, "Dart pub package cache", true),
        entry!("mix-build", "elixir", Project, "Mix build output", false),
        entry!("mix-deps", "elixir", Project, "Mix dependencies", true),
        entry!("hex-cache", "elixir", Global, "Hex package cache", true),
        entry!(
            "stack-work",
            "haskell",
            Project,
            "Stack project build state",
            false
        ),
        entry!(
            "cabal-dist",
            "haskell",
            Project,
            "Cabal new-build output",
            false
        ),
        entry!(
            "stack-cache",
            "haskell",
            Global,
            "Stack shared programs and snapshots",
            true
        ),
        entry!(
            "cabal-store",
            "haskell",
            Global,
            "Cabal package store",
            true
        ),
        entry!(
            "terraform-modules",
            "terraform",
            Project,
            "Terraform providers and modules",
            true
        ),
        entry!(
            "terraform-plugin-cache",
            "terraform",
            Global,
            "Configured Terraform provider cache",
            true
        ),
        entry!("renv-library", "r", Project, "renv project library", true),
        entry!(
            "trivy-cache",
            "security",
            Global,
            "Trivy vulnerability databases and scan results",
            true
        ),
        blocked_entry!(
            "huggingface-cache",
            "ai",
            Global,
            "Hugging Face models and datasets (scan only; large downloads that may be gated or removed upstream)",
            true
        ),
        entry!(
            "wasmtime-cache",
            "wasm",
            Global,
            "Wasmtime compiled module cache",
            false
        ),
        entry!(
            "homebrew-downloads",
            "homebrew",
            Global,
            "Homebrew downloaded bottles, casks, and sources",
            true
        ),
        blocked_entry!(
            "renv-cache",
            "r",
            Global,
            "renv shared package cache (scan only; may back project libraries)",
            true
        ),
        entry!(
            "macos-chrome-signing-clones",
            "macos",
            Global,
            "Temporary Google Chrome copies left behind by code signing",
            false
        ),
        entry!(
            "macos-temporary-build-cache",
            "macos",
            Global,
            "Recognized developer build output in macOS temporary storage",
            false
        ),
        blocked_entry!(
            "macos-temporary-workspace",
            "macos",
            Global,
            "Large temporary project workspace (scan only; may contain unique work)",
            false
        ),
        entry!(
            "cachedir-tag",
            "other",
            Project,
            "Directory carrying a valid CACHEDIR.TAG",
            false
        ),
        entry!("rumdl-cache", "other", Project, "rumdl lint cache", false),
        entry!(
            "mise-cache",
            "other",
            Global,
            "mise version lists and tool metadata",
            true
        ),
    ]
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME").map(PathBuf::from)
}

/// Conservative default project roots: common source directories, then cwd.
pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = home_dir() {
        for name in ["Projects", "Developer", "src", "code"] {
            let path = home.join(name);
            if path.is_dir() {
                roots.push(path);
            }
        }
    }
    if roots.is_empty()
        && let Ok(cwd) = env::current_dir()
    {
        roots.push(cwd);
    }
    roots
}

pub(crate) fn identify_project_cache(path: &Path) -> Option<ProjectKind> {
    identify_named_cache(path).or_else(|| identify_tagged_cache(path))
}

/// Recognize a directory by its own tag, whatever it is called.
pub(crate) fn identify_tagged_cache(path: &Path) -> Option<ProjectKind> {
    is_tagged_cache(path).then(|| project("cachedir-tag", "other", false))
}

/// Whether a tag makes `path` a cache. Scan-only stores and rustup's toolchains
/// can carry a tag too, but their own kinds decide what may be removed.
pub(crate) fn is_tagged_cache(path: &Path) -> bool {
    valid_cachedir_tag(path) && !touches_protected_data(path)
}

/// Whether removing `path` would reach into a scan-only store, a Hugging Face
/// home, which holds the access token, or a rustup home.
pub(crate) fn touches_protected_data(path: &Path) -> bool {
    let Ok(path) = path.canonicalize() else {
        return true;
    };
    let home = home_dir();
    let cache = cache_dir();
    let resolved = |location: PathBuf| location.canonicalize().ok();
    let in_or_around_store = scan_only_stores(home.as_deref(), cache.as_deref())
        .into_iter()
        .filter_map(|store| resolved(store.path))
        .any(|store| path.starts_with(&store) || store.starts_with(&path));
    let around_home = hugging_face_homes(cache.as_deref())
        .into_iter()
        .chain(configured_directory("RUSTUP_HOME"))
        .chain(home.map(|home| home.join(".rustup")))
        .filter_map(resolved)
        .any(|home| home.starts_with(&path));
    in_or_around_store || around_home || is_in_rustup_home(&path)
}

/// Whether `path` is or lies inside a rustup home, wherever that is.
fn is_in_rustup_home(path: &Path) -> bool {
    path.ancestors().any(|ancestor| {
        ancestor.join("settings.toml").is_file() && ancestor.join("toolchains").is_dir()
    })
}

/// Recognize a directory by its name and the project files that go with it.
pub(crate) fn identify_named_cache(path: &Path) -> Option<ProjectKind> {
    let name = path.file_name()?.to_str()?;
    let parent = path.parent()?;

    match name {
        "target" if parent.join("Cargo.toml").is_file() => {
            Some(project("cargo-target", "rust", false))
        }
        "incremental" if is_cargo_profile_directory(parent) => {
            Some(project("cargo-incremental", "rust", false))
        }
        "target" if parent.join("pom.xml").is_file() => Some(project("maven-target", "jvm", false)),
        ".venv" | "venv" if path.join("pyvenv.cfg").is_file() => {
            Some(project("python-venv", "python", true))
        }
        "__pycache__" => Some(project("python-bytecode", "python", false)),
        ".pytest_cache" => Some(project("pytest-cache", "python", false)),
        ".mypy_cache" => Some(project("mypy-cache", "python", false)),
        ".ruff_cache" => Some(project("ruff-cache", "python", false)),
        ".rumdl_cache" => Some(project("rumdl-cache", "other", false)),
        ".tox" if has_any_file(parent, &["tox.ini", "pyproject.toml"]) => {
            Some(project("tox-env", "python", true))
        }
        ".nox" if has_any_file(parent, &["noxfile.py", "pyproject.toml"]) => {
            Some(project("nox-env", "python", true))
        }
        "node_modules" if has_any_file(parent, &["package.json", "deno.json", "deno.jsonc"]) => {
            Some(project("node-modules", "javascript", true))
        }
        ".next" if is_web_build(path, parent) => Some(project("next-build", "javascript", false)),
        ".nuxt" if is_web_build(path, parent) => Some(project("nuxt-build", "javascript", false)),
        ".svelte-kit" if is_web_build(path, parent) => {
            Some(project("sveltekit-build", "javascript", false))
        }
        ".parcel-cache" if is_web_build(path, parent) => {
            Some(project("parcel-cache", "javascript", false))
        }
        // Both tools own only this part of their directory. Next to it, `.turbo`
        // holds the link to a remote cache.
        "cache" => {
            let root = parent.parent()?;
            match parent.file_name()?.to_str()? {
                ".angular" if root.join("angular.json").is_file() => {
                    Some(project("angular-cache", "javascript", false))
                }
                ".turbo" if has_any_file(root, &["turbo.json", "turbo.jsonc"]) => {
                    Some(project("turbo-cache", "javascript", false))
                }
                _ => None,
            }
        }
        ".gradle" if is_gradle_project(parent) => {
            Some(project("gradle-project-cache", "jvm", false))
        }
        "build" if is_gradle_project(parent) => Some(project("gradle-build", "jvm", false)),
        "build" if parent.join("pubspec.yaml").is_file() => {
            Some(project("dart-build", "dart", false))
        }
        "build" if path.join("CMakeCache.txt").is_file() => {
            Some(project("cmake-build", "cpp", false))
        }
        value if value.starts_with("cmake-build-") && path.join("CMakeCache.txt").is_file() => {
            Some(project("cmake-build", "cpp", false))
        }
        "bin" if has_dotnet_project(parent) => Some(project("dotnet-bin", "dotnet", false)),
        "obj" if has_dotnet_project(parent) => Some(project("dotnet-obj", "dotnet", false)),
        "bundle"
            if parent.file_name().and_then(|part| part.to_str()) == Some("vendor")
                && parent
                    .parent()
                    .is_some_and(|root| root.join("Gemfile").is_file()) =>
        {
            Some(project("bundler-vendor", "ruby", true))
        }
        "vendor" if parent.join("composer.json").is_file() => {
            Some(project("composer-vendor", "php", true))
        }
        ".build" if parent.join("Package.swift").is_file() => {
            Some(project("swift-build", "swift", false))
        }
        "zig-cache" | ".zig-cache" if parent.join("build.zig").is_file() => {
            Some(project("zig-project-cache", "zig", false))
        }
        ".dart_tool" if parent.join("pubspec.yaml").is_file() => {
            Some(project("dart-tool", "dart", true))
        }
        "_build" if parent.join("mix.exs").is_file() => Some(project("mix-build", "elixir", false)),
        "deps" if parent.join("mix.exs").is_file() => Some(project("mix-deps", "elixir", true)),
        ".stack-work" if has_any_file(parent, &["stack.yaml", "package.yaml"]) => {
            Some(project("stack-work", "haskell", false))
        }
        "dist-newstyle"
            if parent.join("cabal.project").is_file() || has_extension(parent, "cabal") =>
        {
            Some(project("cabal-dist", "haskell", false))
        }
        ".terraform" if has_extension(parent, "tf") => {
            Some(project("terraform-modules", "terraform", true))
        }
        "library"
            if parent.file_name().and_then(|part| part.to_str()) == Some("renv")
                && parent
                    .parent()
                    .is_some_and(|root| root.join("renv.lock").is_file()) =>
        {
            Some(project("renv-library", "r", true))
        }
        _ => None,
    }
}

fn project(kind: &'static str, ecosystem: &'static str, network_restore: bool) -> ProjectKind {
    ProjectKind {
        kind,
        ecosystem,
        network_restore,
    }
}

/// A Cargo profile output directory such as `target/debug` or
/// `target/<triple>/release`: it holds Cargo's build lock and fingerprints and
/// sits directly in a Cargo target directory or in a target-triple directory
/// inside one.
pub(crate) fn is_cargo_profile_directory(path: &Path) -> bool {
    if !path.join(".cargo-lock").is_file() || !path.join(".fingerprint").is_dir() {
        return false;
    }
    let is_cargo_target = |dir: &Path| {
        dir.file_name().and_then(|name| name.to_str()) == Some("target")
            && dir
                .parent()
                .is_some_and(|root| root.join("Cargo.toml").is_file())
    };
    path.parent()
        .is_some_and(|dir| is_cargo_target(dir) || dir.parent().is_some_and(is_cargo_target))
}

fn has_any_file(parent: &Path, names: &[&str]) -> bool {
    names.iter().any(|name| parent.join(name).is_file())
}

fn is_gradle_project(parent: &Path) -> bool {
    has_any_file(
        parent,
        &[
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
        ],
    )
}

fn has_extension(parent: &Path, extension: &str) -> bool {
    fs::read_dir(parent).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.path().extension().and_then(|value| value.to_str()) == Some(extension)
        })
    })
}

fn has_dotnet_project(parent: &Path) -> bool {
    ["csproj", "fsproj", "vbproj"]
        .into_iter()
        .any(|extension| has_extension(parent, extension))
}

/// File that marks its directory as a cache: <https://bford.info/cachedir/>.
pub(crate) const CACHEDIR_TAG: &str = "CACHEDIR.TAG";

pub(crate) fn valid_cachedir_tag(path: &Path) -> bool {
    const SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";
    read_regular_file(&path.join(CACHEDIR_TAG))
        .is_some_and(|contents| contents.lines().next() == Some(SIGNATURE))
}

/// The text of a regular file. Opening a pipe would wait for a writer.
fn read_regular_file(path: &Path) -> Option<String> {
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file())
        .then(|| fs::read_to_string(path).ok())?
}

/// The directory an environment variable names. The tools that read these
/// variables resolve a relative one from the working directory.
fn configured_directory(variable: &str) -> Option<PathBuf> {
    std::path::absolute(env::var_os(variable)?).ok()
}

fn hugging_face_homes(cache: Option<&Path>) -> Vec<PathBuf> {
    cache
        .map(|cache| cache.join("huggingface"))
        .into_iter()
        .chain(configured_directory("HF_HOME"))
        .collect()
}

/// Whether a directory is laid out like a Hugging Face hub cache, with nothing
/// else next to the downloads.
fn is_hugging_face_hub(path: &Path) -> bool {
    let is_download = |child: &PathBuf| {
        let name = child.file_name().unwrap_or_default().to_string_lossy();
        ["models--", "datasets--", "spaces--"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
    };
    let children = real_subdirectories(path);
    children.iter().any(is_download)
        && children
            .iter()
            .all(|child| is_download(child) || child.ends_with("blobs"))
}

fn cache_dir() -> Option<PathBuf> {
    xdg_dir("XDG_CACHE_HOME").or_else(|| home_dir().map(|home| home.join(".cache")))
}

/// The directory a variable of the XDG specification names. The specification
/// says to ignore a relative path, which would name a different directory in
/// every project.
fn xdg_dir(variable: &str) -> Option<PathBuf> {
    env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// Whether a directory with the name of a build cache belongs to the JavaScript
/// project around it, and is not a checkout that happens to have that name.
fn is_web_build(path: &Path, project: &Path) -> bool {
    project.join("package.json").is_file() && !path.join(".git").exists()
}

/// The parts of a tool's directory that can be rebuilt. Like a cache that is a
/// symbolic link itself, one below a linked directory is left alone.
fn parts_of(
    tool: &Path,
    parts: &[&str],
    kind: &'static str,
    ecosystem: &'static str,
) -> Vec<GlobalPath> {
    parts
        .iter()
        .map(|part| tool.join(part))
        .filter(|path| {
            !path
                .ancestors()
                .skip(1)
                .take_while(|directory| directory.starts_with(tool))
                .any(Path::is_symlink)
        })
        .map(|path| global(path, kind, ecosystem, true))
        .collect()
}

/// Shared stores that may hold what cannot be downloaded again.
fn scan_only_stores(home: Option<&Path>, cache: Option<&Path>) -> Vec<GlobalPath> {
    let mut stores = Vec::new();
    if let Some(home) = home {
        stores.push(global_blocked(
            home.join(".m2/repository"),
            "maven-repository",
            "jvm",
            true,
        ));
    }
    if let Some(cache) = cache {
        stores.push(global_blocked(
            cache.join("R/renv"),
            "renv-cache",
            "r",
            true,
        ));
    }
    let hugging_face = |path: PathBuf| global_blocked(path, "huggingface-cache", "ai", true);
    for home in hugging_face_homes(cache) {
        // The directory itself also holds the access token.
        for store in ["hub", "xet", "datasets"] {
            stores.push(hugging_face(home.join(store)));
        }
    }
    // The variable can name any directory, so its content has to agree.
    stores.extend(
        configured_directory("HF_HUB_CACHE")
            .filter(|path| is_hugging_face_hub(path))
            .map(hugging_face),
    );
    stores
}

pub(crate) fn global_paths() -> Vec<GlobalPath> {
    let home = home_dir();
    let cache = cache_dir();
    let data =
        xdg_dir("XDG_DATA_HOME").or_else(|| home.as_ref().map(|home| home.join(".local/share")));

    let mut paths = scan_only_stores(home.as_deref(), cache.as_deref());
    if let Some(home) = &home {
        paths.extend([
            global(
                home.join(".cargo/registry/cache"),
                "cargo-registry",
                "rust",
                true,
            ),
            global(home.join(".cargo/git/checkouts"), "cargo-git", "rust", true),
            global(home.join(".npm/_cacache"), "npm-cache", "javascript", true),
            global(
                home.join(".bun/install/cache"),
                "bun-cache",
                "javascript",
                true,
            ),
            global(
                home.join(".gradle/caches"),
                "gradle-global-cache",
                "jvm",
                true,
            ),
            global(
                home.join(".nuget/packages"),
                "nuget-packages",
                "dotnet",
                true,
            ),
            global(home.join(".pub-cache"), "pub-cache", "dart", true),
            global(home.join(".stack/programs"), "stack-cache", "haskell", true),
            global(
                home.join(".stack/snapshots"),
                "stack-cache",
                "haskell",
                true,
            ),
            global(home.join(".stack/indices"), "stack-cache", "haskell", true),
            global(home.join(".cabal/store"), "cabal-store", "haskell", true),
            global(home.join(".hex/packages"), "hex-cache", "elixir", true),
            global(home.join("go/pkg/mod"), "go-module-cache", "go", true),
            global(home.join(".swiftpm/cache"), "swiftpm-cache", "swift", true),
            global(
                home.join(".pluginVerifier/loaded-plugins"),
                "jetbrains-plugin-verifier-cache",
                "jvm",
                true,
            ),
        ]);

        if cfg!(target_os = "macos") {
            let mac_caches = home.join("Library/Caches");
            paths.extend([
                global(mac_caches.join("pip"), "pip-cache", "python", true),
                global(mac_caches.join("uv"), "uv-cache", "python", true),
                global(mac_caches.join("mise"), "mise-cache", "other", true),
                global(mac_caches.join("deno"), "deno-cache", "javascript", true),
                global(
                    mac_caches.join("ms-playwright"),
                    "playwright-cache",
                    "javascript",
                    true,
                ),
                global(mac_caches.join("go-build"), "go-build-cache", "go", false),
                global(mac_caches.join("composer"), "composer-cache", "php", true),
                global(mac_caches.join("ccache"), "ccache", "cpp", false),
                global(mac_caches.join("pnpm"), "pnpm-cache", "javascript", true),
                global(mac_caches.join("Yarn"), "yarn-cache", "javascript", true),
                global(
                    mac_caches.join("node-gyp"),
                    "node-gyp-cache",
                    "javascript",
                    true,
                ),
                global(
                    mac_caches.join("electron"),
                    "electron-cache",
                    "javascript",
                    true,
                ),
                global(
                    mac_caches.join("Cypress"),
                    "cypress-cache",
                    "javascript",
                    true,
                ),
                global(
                    mac_caches.join("golangci-lint"),
                    "golangci-lint-cache",
                    "go",
                    false,
                ),
                global(mac_caches.join("goimports"), "goimports-cache", "go", false),
                global(mac_caches.join("Mozilla.sccache"), "sccache", "cpp", false),
                global(
                    mac_caches.join("BytecodeAlliance.wasmtime"),
                    "wasmtime-cache",
                    "wasm",
                    false,
                ),
                global(
                    mac_caches.join("CocoaPods"),
                    "cocoapods-cache",
                    "swift",
                    true,
                ),
                global(mac_caches.join("trivy"), "trivy-cache", "security", true),
                global(
                    home.join("Library/pnpm/store"),
                    "pnpm-store",
                    "javascript",
                    true,
                ),
                global(
                    home.join("Library/Developer/Xcode/DerivedData"),
                    "xcode-derived-data",
                    "swift",
                    false,
                ),
                global(
                    mac_caches.join("org.swift.swiftpm"),
                    "swiftpm-cache",
                    "swift",
                    true,
                ),
            ]);
        }

        // Puppeteer uses this path on every platform, whatever XDG_CACHE_HOME says.
        paths.push(global(
            home.join(".cache/puppeteer"),
            "puppeteer-cache",
            "javascript",
            true,
        ));
        paths.extend(parts_of(
            &home.join(".yarn"),
            &["berry/cache"],
            "yarn-cache",
            "javascript",
        ));
        add_npx_caches(home, &mut paths);
        add_ruby_gem_caches(home, &mut paths);
        if cfg!(target_os = "macos") {
            add_xcode_device_support(home, &mut paths);
        }

        #[cfg(target_os = "macos")]
        paths.extend(crate::macos::temporary_paths(home));
    }

    if let Some(cache) = &cache {
        paths.extend([
            global(cache.join("pip"), "pip-cache", "python", true),
            global(cache.join("uv"), "uv-cache", "python", true),
            global(cache.join("mise"), "mise-cache", "other", true),
            global(cache.join("pre-commit"), "pre-commit-cache", "python", true),
            global(cache.join("deno"), "deno-cache", "javascript", true),
            global(cache.join("go-build"), "go-build-cache", "go", false),
            global(cache.join("ccache"), "ccache", "cpp", false),
            global(cache.join("zig"), "zig-global-cache", "zig", true),
            global(cache.join("composer"), "composer-cache", "php", true),
            global(cache.join("pnpm"), "pnpm-cache", "javascript", true),
            global(cache.join("yarn"), "yarn-cache", "javascript", true),
            global(cache.join("node-gyp"), "node-gyp-cache", "javascript", true),
            global(cache.join("electron"), "electron-cache", "javascript", true),
            global(cache.join("Cypress"), "cypress-cache", "javascript", true),
            global(
                cache.join("golangci-lint"),
                "golangci-lint-cache",
                "go",
                false,
            ),
            global(cache.join("goimports"), "goimports-cache", "go", false),
            global(cache.join("sccache"), "sccache", "cpp", false),
            global(cache.join("wasmtime"), "wasmtime-cache", "wasm", false),
            global(cache.join("trivy"), "trivy-cache", "security", true),
        ]);
    }
    if let Some(cache) = &cache {
        // Corepack uses this path on macOS too. Next to the downloads it keeps
        // the versions to use by default, which `corepack install -g` sets.
        paths.extend(parts_of(
            &cache.join("node/corepack"),
            &["v1"],
            "corepack-cache",
            "javascript",
        ));
        // The unstaged changes prek sets aside while hooks run are in `patches`.
        paths.extend(parts_of(
            &cache.join("prek"),
            &["cache", "hooks", "repos", "tools"],
            "pre-commit-cache",
            "python",
        ));
    }
    let mac_caches = home
        .as_ref()
        .filter(|_| cfg!(target_os = "macos"))
        .map(|home| home.join("Library/Caches"));
    for caches in mac_caches.iter().chain(&cache) {
        paths.extend(parts_of(
            &caches.join("pypoetry"),
            &["cache", "artifacts"],
            "poetry-cache",
            "python",
        ));
        paths.extend(parts_of(
            &caches.join("Homebrew"),
            &["downloads"],
            "homebrew-downloads",
            "homebrew",
        ));
    }
    if let Some(data) = &data {
        paths.push(global(
            data.join("pnpm/store"),
            "pnpm-store",
            "javascript",
            true,
        ));
    }

    for (variable, kind, ecosystem, network) in [
        ("DENO_DIR", "deno-cache", "javascript", true),
        ("GOCACHE", "go-build-cache", "go", false),
        ("GOMODCACHE", "go-module-cache", "go", true),
        ("MISE_CACHE_DIR", "mise-cache", "other", true),
        (
            "TF_PLUGIN_CACHE_DIR",
            "terraform-plugin-cache",
            "terraform",
            true,
        ),
    ] {
        if let Some(value) = env::var_os(variable) {
            let path = PathBuf::from(value);
            if safe_dynamic_global_path(variable, &path, home.as_deref()) {
                paths.push(global(path, kind, ecosystem, network));
            }
        }
    }

    paths.retain(|path| path.kind != "mise-cache" || !holds_mise_state(&path.path));
    let mut seen = HashSet::new();
    paths.retain(|path| seen.insert(path.path.clone()));
    paths
}

/// Whether mise keeps more than its cache in `path`. Its directories can be
/// configured to be the same one, which then also holds the installed tools,
/// the settings or the trust decisions.
fn holds_mise_state(path: &Path) -> bool {
    [
        "config.toml",
        "installs",
        "plugins",
        "shims",
        "tracked-configs",
        "trusted-configs",
    ]
    .iter()
    .any(|name| path.join(name).exists())
}

fn safe_dynamic_global_path(variable: &str, path: &Path, home: Option<&Path>) -> bool {
    if !path.is_absolute()
        || path == Path::new("/")
        || home.is_some_and(|home| path == home || home.starts_with(path))
    {
        return false;
    }
    let leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match variable {
        "DENO_DIR" => leaf.contains("deno"),
        "GOCACHE" => leaf.contains("go-build") || leaf.contains("gocache"),
        "GOMODCACHE" => leaf == "mod" || leaf.contains("gomod"),
        "MISE_CACHE_DIR" => leaf.contains("mise"),
        "TF_PLUGIN_CACHE_DIR" => leaf.contains("terraform") || leaf.contains("plugin"),
        _ => false,
    }
}

fn global(
    path: PathBuf,
    kind: &'static str,
    ecosystem: &'static str,
    network_restore: bool,
) -> GlobalPath {
    GlobalPath {
        path,
        label: None,
        kind,
        ecosystem,
        network_restore,
        cleanable: true,
        minimum_bytes: 0,
    }
}

fn global_blocked(
    path: PathBuf,
    kind: &'static str,
    ecosystem: &'static str,
    network_restore: bool,
) -> GlobalPath {
    GlobalPath {
        path,
        label: None,
        kind,
        ecosystem,
        network_restore,
        cleanable: false,
        minimum_bytes: 0,
    }
}

/// npx keeps one directory per distinct set of requested packages, named by a
/// hash of 16 hexadecimal digits, so each is its own cache. The label says what
/// it holds and keeps the hash, because two can hold the same packages.
fn add_npx_caches(home: &Path, paths: &mut Vec<GlobalPath>) {
    let store = home.join(".npm/_npx");
    if !fs::symlink_metadata(&store).is_ok_and(|metadata| metadata.is_dir()) {
        return;
    }
    for path in real_subdirectories(&store) {
        let Some(hash) = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| name.len() == 16 && name.chars().all(|c| c.is_ascii_hexdigit()))
        else {
            continue;
        };
        let label =
            npx_packages(&path).map(|packages| format!("npx {} ({hash})", packages.join(" ")));
        paths.push(GlobalPath {
            label,
            ..global(path, "npx-cache", "javascript", true)
        });
    }
}

/// The packages npx installed in `directory`, or `None` when its manifest does
/// not say.
fn npx_packages(directory: &Path) -> Option<Vec<String>> {
    let manifest = read_regular_file(&directory.join("package.json"))?;
    let manifest: serde_json::Value = serde_json::from_str(&manifest).ok()?;
    let packages: Vec<String> = manifest["dependencies"]
        .as_object()?
        .keys()
        .cloned()
        .collect();
    (!packages.is_empty()).then_some(packages)
}

/// Visible directories in `parent`, sorted, without following links.
fn real_subdirectories(parent: &Path) -> Vec<PathBuf> {
    let mut children: Vec<PathBuf> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            !entry.file_name().to_string_lossy().starts_with('.')
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
        })
        .map(|entry| entry.path())
        .collect();
    children.sort();
    children
}

fn add_ruby_gem_caches(home: &Path, paths: &mut Vec<GlobalPath>) {
    let ruby_root = home.join(".gem/ruby");
    if let Ok(versions) = fs::read_dir(ruby_root) {
        for version in versions.flatten() {
            let path = version.path().join("cache");
            paths.push(global(path, "gem-cache", "ruby", true));
        }
    }
}

/// Platform folders under which Xcode stores per-device symbol caches.
const DEVICE_SUPPORT_FOLDERS: [&str; 4] = [
    "iOS DeviceSupport",
    "watchOS DeviceSupport",
    "tvOS DeviceSupport",
    "visionOS DeviceSupport",
];

/// Xcode re-extracts a device's symbols from the device the next time it is
/// attached, so each `<device> <os> (<build>)` directory is its own cache.
fn add_xcode_device_support(home: &Path, paths: &mut Vec<GlobalPath>) {
    let xcode = home.join("Library/Developer/Xcode");
    for folder in DEVICE_SUPPORT_FOLDERS {
        paths.extend(
            real_subdirectories(&xcode.join(folder))
                .into_iter()
                .map(|path| global(path, "xcode-device-support", "xcode", false)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_cache_paths_reject_broad_or_unrelated_directories() {
        let home = Path::new("/home/developer");
        assert!(!safe_dynamic_global_path(
            "GOCACHE",
            Path::new("/"),
            Some(home)
        ));
        assert!(!safe_dynamic_global_path("GOCACHE", home, Some(home)));
        assert!(!safe_dynamic_global_path(
            "GOCACHE",
            Path::new("/tmp"),
            Some(home)
        ));
        assert!(safe_dynamic_global_path(
            "GOCACHE",
            Path::new("/var/cache/go-build"),
            Some(home)
        ));
        assert!(safe_dynamic_global_path(
            "GOCACHE",
            Path::new("/var/cache/go-build"),
            None
        ));
        assert!(safe_dynamic_global_path(
            "MISE_CACHE_DIR",
            Path::new("/var/cache/mise"),
            Some(home)
        ));
        assert!(!safe_dynamic_global_path(
            "MISE_CACHE_DIR",
            Path::new("/home/developer/.config"),
            Some(home)
        ));
    }

    #[test]
    fn mise_state_next_to_its_cache_is_noticed() {
        for state in [
            "config.toml",
            "installs",
            "plugins",
            "shims",
            "tracked-configs",
            "trusted-configs",
        ] {
            let mise = tempfile::tempdir().unwrap();
            fs::create_dir(mise.path().join("node")).unwrap();
            assert!(!holds_mise_state(mise.path()));
            fs::create_dir(mise.path().join(state)).unwrap();
            assert!(holds_mise_state(mise.path()), "{state}");
        }
    }

    #[test]
    fn potentially_irreplaceable_shared_stores_are_scan_only() {
        let entries = catalog();
        for kind in [
            "huggingface-cache",
            "maven-repository",
            "renv-cache",
            "macos-temporary-workspace",
        ] {
            let entry = entries.iter().find(|entry| entry.kind == kind).unwrap();
            assert!(!entry.cleanable, "{kind} must remain scan-only");
        }
    }

    #[test]
    fn rebuildable_tool_downloads_are_cleanable() {
        let entries = catalog();
        for kind in [
            "homebrew-downloads",
            "jetbrains-plugin-verifier-cache",
            "npx-cache",
            "playwright-cache",
            "pnpm-cache",
            "corepack-cache",
            "pre-commit-cache",
            "trivy-cache",
        ] {
            let entry = entries.iter().find(|entry| entry.kind == kind).unwrap();
            assert!(entry.cleanable, "{kind} should be cleanable");
            assert!(
                entry.network_restore,
                "{kind} requires a download to restore"
            );
        }
    }

    #[test]
    fn npx_lists_one_labelled_entry_per_command() {
        let home = tempfile::tempdir().unwrap();
        let npx = home.path().join(".npm/_npx");
        for (hash, manifest) in [
            (
                "111111111111111a",
                Some(r#"{"dependencies":{"@scope/tool":"^1.0.0"}}"#),
            ),
            (
                "222222222222222b",
                Some(r#"{"dependencies":{"one":"1","two":"2"}}"#),
            ),
            ("333333333333333c", Some("{ not json")),
            ("444444444444444d", None),
        ] {
            fs::create_dir_all(npx.join(hash)).unwrap();
            if let Some(manifest) = manifest {
                fs::write(npx.join(hash).join("package.json"), manifest).unwrap();
            }
        }
        fs::write(npx.join("file"), "").unwrap();
        fs::create_dir_all(npx.join("project")).unwrap();

        let mut paths = Vec::new();
        add_npx_caches(home.path(), &mut paths);

        let entries: Vec<(PathBuf, Option<&str>)> = paths
            .iter()
            .map(|entry| (entry.path.clone(), entry.label.as_deref()))
            .collect();
        assert_eq!(
            entries,
            [
                (
                    npx.join("111111111111111a"),
                    Some("npx @scope/tool (111111111111111a)")
                ),
                (
                    npx.join("222222222222222b"),
                    Some("npx one two (222222222222222b)")
                ),
                (npx.join("333333333333333c"), None),
                (npx.join("444444444444444d"), None),
            ]
        );
    }

    #[test]
    fn a_pipe_in_place_of_a_file_does_not_stall_a_scan() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().to_path_buf();
        for name in ["package.json", CACHEDIR_TAG] {
            use std::os::unix::ffi::OsStrExt;
            let path = std::ffi::CString::new(directory.join(name).as_os_str().as_bytes()).unwrap();
            // SAFETY: `path` is a valid NUL-terminated string for the whole call.
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send((npx_packages(&directory), valid_cachedir_tag(&directory)));
        });
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(20)),
            Ok((None, false))
        );
    }

    #[test]
    fn a_linked_npx_store_is_not_listed() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        fs::create_dir_all(elsewhere.path().join("0123456789abcdef")).unwrap();
        fs::create_dir_all(home.path().join(".npm")).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), home.path().join(".npm/_npx")).unwrap();

        let mut paths = Vec::new();
        add_npx_caches(home.path(), &mut paths);
        assert!(paths.is_empty());
    }

    #[test]
    fn device_support_lists_one_entry_per_real_device_directory() {
        let home = tempfile::tempdir().unwrap();
        let xcode = home.path().join("Library/Developer/Xcode");
        for dir in [
            "iOS DeviceSupport/iPhone15,2 26.1 (23B85)",
            "iOS DeviceSupport/iPhone15,2 26.2 (23C55)",
            "watchOS DeviceSupport/Watch7,1 11.0 (22R350)",
            "visionOS DeviceSupport/RealityDevice14,1 2.0 (22N5)",
            "iOS DeviceSupport/.hidden",
        ] {
            fs::create_dir_all(xcode.join(dir)).unwrap();
        }
        fs::write(xcode.join("iOS DeviceSupport/.DS_Store"), "").unwrap();
        fs::write(xcode.join("tvOS DeviceSupport"), "not a directory").unwrap();
        #[cfg(unix)]
        {
            let elsewhere = home.path().join("elsewhere");
            fs::create_dir_all(&elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, xcode.join("iOS DeviceSupport/linked")).unwrap();
        }

        let mut paths = Vec::new();
        add_xcode_device_support(home.path(), &mut paths);

        let names: Vec<String> = paths
            .iter()
            .map(|entry| {
                entry
                    .path
                    .strip_prefix(&xcode)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            names,
            [
                "iOS DeviceSupport/iPhone15,2 26.1 (23B85)",
                "iOS DeviceSupport/iPhone15,2 26.2 (23C55)",
                "watchOS DeviceSupport/Watch7,1 11.0 (22R350)",
                "visionOS DeviceSupport/RealityDevice14,1 2.0 (22N5)",
            ]
        );
        assert!(paths.iter().all(|entry| {
            entry.kind == "xcode-device-support"
                && entry.ecosystem == "xcode"
                && !entry.network_restore
                && entry.cleanable
        }));
    }
}
