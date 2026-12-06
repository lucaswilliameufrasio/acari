use anyhow::Context;

pub(super) fn desktop_command(action: Option<&acari::config::DesktopAction>) -> anyhow::Result<()> {
    use acari::application::launcher::{self, Platform, Roots};
    use acari::config::DesktopAction;

    let (apply, remove) = match action {
        None => return acari::ui::desktop::run_desktop(),
        Some(DesktopAction::Package { out }) => return desktop_package(out),
        Some(DesktopAction::Install { apply }) => (*apply, false),
        Some(DesktopAction::Uninstall { apply }) => (*apply, true),
    };
    let platform = Platform::current().context("no application menu support on this system")?;
    let roots = Roots::detect(platform)?;
    // The launcher points at the real binary, not a symlink that may move.
    let exe = launcher_target(std::env::current_exe()?.canonicalize()?);
    let plan = launcher::plan(platform, &roots, &launcher::Launch::Installed(exe.clone()))?;
    let verb = if remove { "Remove" } else { "Write" };
    for file in &plan.files {
        println!("{verb} {}", file.path.display());
    }
    if let Some(shortcut) = &plan.shortcut {
        println!("{verb} {}", shortcut.path.display());
    }
    if !remove {
        println!("Launches: {} --desktop", exe.display());
    }
    if !apply {
        println!(
            "Preview only; pass --apply to {}.",
            if remove { "remove" } else { "install" }
        );
        return Ok(());
    }
    if remove {
        let removed = launcher::uninstall(&plan)?;
        launcher::refresh(platform, &roots);
        println!("Removed {} file(s).", removed.len());
    } else {
        launcher::install(&plan)?;
        launcher::refresh(platform, &roots);
        println!("Installed. Look for \"Acarí\" in your application menu.");
    }
    Ok(())
}

/// Release packaging: lay out the files of a package around this binary.
fn desktop_package(out: &std::path::Path) -> anyhow::Result<()> {
    use acari::application::launcher::{self, Launch, Platform, Roots};

    if out.exists() && std::fs::read_dir(out)?.next().is_some() {
        anyhow::bail!("{} must be empty", out.display());
    }
    let platform = Platform::current().context("unsupported packaging platform")?;
    let roots = Roots {
        home: out.to_path_buf(),
        data: match platform {
            Platform::Linux => out.join("usr/share"),
            _ => out.to_path_buf(),
        },
        local: out.to_path_buf(),
    };
    let exe = std::env::current_exe()?.canonicalize()?;
    let plan = launcher::plan(platform, &roots, &Launch::Packaged(exe))?;
    launcher::install(&plan)?;
    for file in &plan.files {
        println!("{}", file.path.display());
    }
    Ok(())
}

/// Inside an AppImage the binary lives in a temporary mount that disappears
/// on exit; the launcher must start the .AppImage file itself.
fn launcher_target(exe: std::path::PathBuf) -> std::path::PathBuf {
    let var = |name| std::env::var_os(name).map(std::path::PathBuf::from);
    match (var("APPIMAGE"), var("APPDIR")) {
        (Some(image), Some(appdir)) if exe.starts_with(&appdir) && image.is_file() => image,
        _ => exe,
    }
}
