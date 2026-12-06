use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    author,
    version,
    about = "acari: find out what is filling your disk and clean it safely",
    after_help = "Start here:\n  acari guide    explain where your disk space went, with next steps\n  acari setup    guided configuration (project folders and more)\n  acari          interactive cleaner for known caches"
)]
pub struct Cli {
    /// Limit scan to specific target names (can be used multiple times)
    #[arg(short, long = "target")]
    pub targets: Vec<String>,

    /// Skip the scan and print available targets
    #[arg(long)]
    pub list: bool,

    /// Run without TUI
    #[arg(long)]
    pub headless: bool,

    /// Open the desktop disk analyzer
    #[arg(long)]
    pub desktop: bool,

    /// Add an ad-hoc path to scan (can be used multiple times)
    #[arg(long = "scan-path")]
    pub scan_paths: Vec<String>,

    /// In headless mode, run clean immediately after scan
    #[arg(long)]
    pub clean: bool,

    /// Simulate cleaning without deleting files (requires --clean)
    #[arg(long, requires = "clean")]
    pub dry_run: bool,

    /// Confirm destructive cleaning in headless mode
    #[arg(long, requires = "clean")]
    pub yes: bool,

    /// Exclude directories matching these patterns (can be used multiple times)
    #[arg(long = "exclude")]
    pub excludes: Vec<String>,

    /// Count allocated blocks (du-style, st_blocks * 512) instead of the
    /// apparent file size reported by st_len
    #[arg(long)]
    pub allocated_size: bool,

    /// Emit structured JSON output in headless mode
    #[arg(long)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Preview ordered cache targets; --apply performs the cleanup.
    Clean(AutomationArgs),
    /// Recheck free space after each target and stop once the goal is reached.
    Ensure {
        #[arg(long)]
        free: String,
        #[command(flatten)]
        options: AutomationArgs,
    },
    /// Diagnose optional integrations and the state directory.
    Doctor,
    /// Preview or apply one maintenance action; run --help for targets.
    Maintain {
        #[arg(value_enum)]
        target: crate::application::maintenance::Target,
        /// Exact device/runtime ID, SDK package, or filesystem path to maintain.
        item: Option<String>,
        #[arg(long, default_value_t = 30)]
        days: u64,
        /// Execute the selected action instead of previewing it.
        #[arg(long)]
        apply: bool,
    },
    /// Open the desktop app, or add it to the system's application menu.
    Desktop {
        #[command(subcommand)]
        action: Option<DesktopAction>,
    },
    /// Install the bundled disk-hygiene skill for coding agents.
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
    /// Inspect linked worktrees; remove only an explicitly selected eligible worktree.
    Worktrees {
        #[arg(long, default_value = crate::application::worktrees::DEFAULT_TICKET_PATTERN)]
        ticket_regex: String,
        #[arg(default_value = ".")]
        repo: std::path::PathBuf,
        #[arg(long, default_value_t = 30)]
        stale_days: u64,
        #[arg(long)]
        remove: Option<std::path::PathBuf>,
        #[arg(long, requires = "remove")]
        apply: bool,
    },
    /// Explain what is filling your disk and what to do about it (start here)
    Guide {
        /// Compare the current full home report with the saved scan.
        #[arg(long, conflicts_with_all = ["paths","background"])]
        diff: bool,
        /// Plan how to recover this much space without deleting anything.
        #[arg(long, conflicts_with = "background")]
        free: Option<String>,
        /// Folders to explore (default: your home, plus the temp dir when it
        /// is on the same disk)
        paths: Vec<String>,
        /// Smallest folder or file worth reporting (e.g. 500MB, 2GB)
        #[arg(long = "min-size", default_value = "1GB")]
        min_size: String,
        /// Builds and worktrees untouched for this many days count as stale
        #[arg(long, default_value_t = 30)]
        stale_days: u64,
        /// Show only one category (games, media, downloads, project-builds,
        /// worktrees, dev-caches, toolchains, containers, vms, large-files,
        /// temp, trash, other)
        #[arg(long)]
        category: Option<String>,
        /// Show every item instead of the top 5 per category
        #[arg(long)]
        all: bool,
        /// Emit the report as JSON
        #[arg(long)]
        json: bool,
        /// Refresh the saved report quietly with low I/O priority (used by
        /// the weekly background job)
        #[arg(long)]
        background: bool,
    },
    /// Quick disk health check (no scan); used by hooks and notifications
    Check {
        /// Path on the volume to measure (default: home).
        path: Option<std::path::PathBuf>,
        /// Agent hook mode: print context only when the disk is low
        #[arg(long, conflicts_with_all = ["notify", "json"])]
        hook: bool,
        /// Show a desktop notification when the disk is low (deduplicated)
        #[arg(long, conflicts_with = "json")]
        notify: bool,
        /// Emit the status as JSON
        #[arg(long)]
        json: bool,
    },
    /// Run the MCP server over stdio (for AI agents; `acari setup agents` installs it)
    Mcp,
    /// Guided configuration; re-run any time to adjust (e.g. `acari setup projects`)
    Setup {
        /// Run only these steps (default: all)
        #[arg(value_enum)]
        steps: Vec<crate::application::setup::SetupStep>,
        /// Accept every default without asking
        #[arg(long)]
        yes: bool,
    },
    /// Manage custom targets
    Target {
        #[command(subcommand)]
        action: TargetAction,
    },
    /// Discover and clean project junk (node_modules, target, build, etc.)
    /// Defaults to the management TUI if no subcommand given.
    Project {
        /// Open the management TUI by default
        #[command(subcommand)]
        action: Option<ProjectAction>,
    },
    /// Show the cleanup history log
    History {
        /// Remove the history log after showing it
        #[arg(long)]
        clear: bool,
        /// Print parsed entries as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show a disk usage overview
    Df {
        /// Split the used space into acari junk, project junk and the rest
        /// (runs a full scan; may take a while)
        #[arg(long)]
        breakdown: bool,
    },
    /// List the largest directories under a path (du-style)
    Du {
        /// Directory to inspect (defaults to the home directory)
        path: Option<String>,
        /// How many entries to show
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Minimum directory size to include (e.g. 100MB)
        #[arg(long = "min-size", default_value = "100MB")]
        min_size: String,
    },
}

#[derive(Debug, clap::Args)]
pub struct AutomationArgs {
    #[arg(long, num_args = 1.., value_delimiter = ',', conflicts_with = "profile")]
    pub targets: Vec<String>,
    #[arg(long)]
    pub profile: Option<String>,
    #[arg(long, conflicts_with = "dry_run")]
    pub apply: bool,
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long)]
    pub guard_cmd: Option<String>,
    #[arg(long)]
    pub lock: Option<std::path::PathBuf>,
    #[arg(long, requires = "lock")]
    pub hold_lock: bool,
    #[arg(long)]
    pub home: Option<std::path::PathBuf>,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Subcommand)]
pub enum DesktopAction {
    /// Add Acarí to the application menu (Launchpad/~/Applications, the
    /// desktop's app list, or the Start Menu), launching this binary.
    Install {
        /// Write the files shown in the preview.
        #[arg(long)]
        apply: bool,
    },
    /// Remove the launcher created by `acari desktop install`.
    Uninstall {
        /// Remove the files shown in the preview.
        #[arg(long)]
        apply: bool,
    },
    /// Lay out a release package (Acari.app, or a /usr tree) around this
    /// binary in an empty folder; used by scripts/package-desktop.sh.
    #[command(hide = true)]
    Package {
        #[arg(long)]
        out: std::path::PathBuf,
    },
}

#[derive(Debug, Subcommand)]
pub enum SkillAction {
    Install {
        #[arg(long, conflicts_with = "project")]
        global: bool,
        #[arg(long)]
        project: bool,
        /// Write the files shown in the preview.
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum TargetAction {
    /// Add a custom target to the config file
    Add {
        /// Target display name
        name: String,
        /// Absolute path to scan
        path: String,
        /// Optional description
        #[arg(short, long)]
        description: Option<String>,
    },
    /// Remove a custom target from the config file
    Remove {
        /// Target name to remove
        name: String,
    },
    /// List all custom targets
    List,
}

#[derive(Debug, Subcommand)]
pub enum ProjectAction {
    /// Show setup guidance/suggestions, or explicitly register the given directories
    Setup {
        /// Existing project directories to register (nothing is added when omitted)
        paths: Vec<String>,
    },
    /// Add a project root
    AddRoot {
        /// Project root path
        path: String,
    },
    /// Remove a project root
    RemoveRoot {
        /// Project root path to remove
        path: String,
    },
    /// List project roots
    ListRoots,
    /// Add a custom junk directory pattern
    AddPattern {
        /// Directory name to find (e.g., .terraform)
        pattern: String,
    },
    /// Remove a custom pattern
    RemovePattern {
        /// Pattern to remove
        pattern: String,
    },
    /// List all patterns (built-in + custom)
    ListPatterns,
    /// Remove all custom patterns
    ClearPatterns,
    /// Scan project roots for junk directories
    Scan {
        /// Project roots to scan (uses config roots if omitted)
        roots: Vec<String>,
        /// Additional junk patterns
        #[arg(short, long = "pattern")]
        patterns: Vec<String>,
        /// Skip built-in patterns
        #[arg(long)]
        no_default_patterns: bool,
        /// Run without TUI
        #[arg(long)]
        headless: bool,
        /// Clean after scan
        #[arg(long)]
        clean: bool,
        /// Simulate cleaning (requires --clean)
        #[arg(long, requires = "clean")]
        dry_run: bool,
        /// Confirm destructive clean (requires --clean)
        #[arg(long, requires = "clean")]
        yes: bool,
        /// Exclude patterns
        #[arg(long = "exclude")]
        excludes: Vec<String>,
        /// Emit structured JSON output
        #[arg(long)]
        json: bool,
    },
}

pub mod target_config;
