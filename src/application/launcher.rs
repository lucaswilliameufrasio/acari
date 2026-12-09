//! `acari desktop install`: a launcher for the desktop app in the system's
//! application menu, pointing at the installed `acari` binary.
//!
//! Nothing is copied but small text files and the icon, so upgrading the
//! binary upgrades the app. Every file carries a marker; uninstall and
//! reinstall touch only files that carry it.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

pub const ICON_SVG: &[u8] = include_bytes!("../../assets/icon/acari.svg");
pub const ICON_PNG_256: &[u8] = include_bytes!("../../assets/icon/acari-256.png");
pub const ICON_PNG_512: &[u8] = include_bytes!("../../assets/icon/acari-512.png");
pub const ICON_ICNS: &[u8] = include_bytes!("../../assets/icon/acari.icns");
pub const ICON_ICO: &[u8] = include_bytes!("../../assets/icon/acari.ico");

/// Matches the Wayland app id and X11 class set by the desktop window, so
/// the window is grouped under this launcher.
pub const APP_ID: &str = "acari";
const BUNDLE_ID: &str = "io.github.lucaswilliameufrasio.acari";
const MARKER: &str = "acari-launcher";
/// Release packages carry a different marker, so `desktop install` and
/// `uninstall` never touch an app bundle that came from a package.
const PACKAGE_MARKER: &str = "acari-package";
/// Sidecar written next to the Windows shortcut after acari creates it. The
/// `.lnk` body is produced by PowerShell, so its bytes cannot authenticate
/// ownership; this manifest records what acari wrote.
const SHORTCUT_MANIFEST_MARKER: &str = "acari-shortcut-manifest";
const SHORTCUT_MANIFEST_SUFFIX: &str = ".acari";

fn marker(launch: &Launch) -> &'static str {
    match launch {
        Launch::Installed(_) => MARKER,
        Launch::Packaged(_) => PACKAGE_MARKER,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    pub fn current() -> Option<Self> {
        if cfg!(target_os = "linux") {
            Some(Self::Linux)
        } else if cfg!(target_os = "macos") {
            Some(Self::MacOs)
        } else if cfg!(windows) {
            Some(Self::Windows)
        } else {
            None
        }
    }
}

#[derive(Debug)]
pub struct LauncherFile {
    pub path: PathBuf,
    pub contents: Vec<u8>,
    pub executable: bool,
    /// Text files carry the marker; binary icons are owned by their folder.
    pub marked: bool,
}

#[derive(Debug)]
pub struct Plan {
    pub files: Vec<LauncherFile>,
    /// Folders created only for the launcher, removed on uninstall when empty.
    pub owned_dirs: Vec<PathBuf>,
    /// Windows: the Start Menu shortcut, created through PowerShell.
    pub shortcut: Option<Shortcut>,
}

#[derive(Debug)]
pub struct Shortcut {
    pub path: PathBuf,
    pub target: PathBuf,
    pub icon: PathBuf,
}

/// Directories the launcher writes to, per platform.
pub struct Roots {
    pub home: PathBuf,
    /// `$XDG_DATA_HOME` (Linux) or `%APPDATA%` (Windows).
    pub data: PathBuf,
    /// `%LOCALAPPDATA%\acari` on Windows, for the icon.
    pub local: PathBuf,
}

impl Roots {
    pub fn detect(platform: Platform) -> Result<Self> {
        let home = dirs::home_dir().context("home directory unavailable")?;
        let data = match platform {
            Platform::Linux => std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(".local/share")),
            Platform::Windows => dirs::config_dir().context("%APPDATA% unavailable")?,
            Platform::MacOs => home.join("Applications"),
        };
        let local = dirs::data_local_dir()
            .unwrap_or_else(|| home.clone())
            .join("acari");
        Ok(Self { home, data, local })
    }
}

/// What the launcher starts.
#[derive(Clone, Debug)]
pub enum Launch {
    /// The `acari` binary already installed at this path (`desktop install`).
    Installed(PathBuf),
    /// A release package: copy this CLI and its desktop sibling side by side.
    Packaged(PathBuf),
}

pub fn desktop_sibling(cli: &Path) -> PathBuf {
    cli.with_file_name(format!("acari-desktop{}", std::env::consts::EXE_SUFFIX))
}

pub fn plan(platform: Platform, roots: &Roots, launch: &Launch) -> Result<Plan> {
    Ok(match (platform, launch) {
        (Platform::Linux, _) => linux_plan(roots, launch)?,
        (Platform::MacOs, _) => macos_plan(roots, launch)?,
        (Platform::Windows, Launch::Installed(exe)) => windows_plan(roots, exe),
        (Platform::Windows, Launch::Packaged(_)) => {
            bail!("Windows packages are built as MSI by the release workflow")
        }
    })
}

fn copy_of(exe: &Path, path: PathBuf) -> Result<LauncherFile> {
    Ok(LauncherFile {
        path,
        contents: std::fs::read(exe)
            .with_context(|| format!("could not read {}", exe.display()))?,
        executable: true,
        marked: false,
    })
}

fn packaged_binaries(exe: &Path, bin_dir: &Path) -> Result<[LauncherFile; 2]> {
    Ok([
        copy_of(exe, bin_dir.join("acari"))?,
        copy_of(&desktop_sibling(exe), bin_dir.join("acari-desktop"))
            .context("install or reinstall acari with the desktop app")?,
    ])
}

fn linux_plan(roots: &Roots, launch: &Launch) -> Result<Plan> {
    let exec = match launch {
        Launch::Installed(exe) => desktop_exec_arg(exe)?,
        Launch::Packaged(_) => "acari".to_string(),
    };
    let marker = marker(launch);
    let icons = roots.data.join("icons/hicolor");
    let entry = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Acarí\n\
         GenericName=Disk Analyzer\n\
         Comment=See what fills your disk and clean it safely\n\
         Exec={exec} --desktop\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         Categories=System;Filesystem;\n\
         Keywords=disk;space;cache;cleanup;\n\
         StartupWMClass={APP_ID}\n\
         X-Acari-Launcher={marker}\n"
    );
    let mut plan = Plan {
        files: vec![
            LauncherFile {
                path: roots.data.join(format!("applications/{APP_ID}.desktop")),
                contents: entry.into_bytes(),
                executable: false,
                marked: true,
            },
            LauncherFile {
                path: icons.join(format!("scalable/apps/{APP_ID}.svg")),
                contents: ICON_SVG.to_vec(),
                executable: false,
                marked: false,
            },
            LauncherFile {
                path: icons.join(format!("256x256/apps/{APP_ID}.png")),
                contents: ICON_PNG_256.to_vec(),
                executable: false,
                marked: false,
            },
            LauncherFile {
                path: icons.join(format!("512x512/apps/{APP_ID}.png")),
                contents: ICON_PNG_512.to_vec(),
                executable: false,
                marked: false,
            },
        ],
        owned_dirs: Vec::new(),
        shortcut: None,
    };
    if let Launch::Packaged(exe) = launch {
        let usr = roots
            .data
            .parent()
            .context("package data dir has no parent")?;
        plan.files.extend(packaged_binaries(exe, &usr.join("bin"))?);
    }
    Ok(plan)
}

/// Quote an `Exec=` argument as the Desktop Entry spec requires. The quoting
/// rule comes first (reserved characters escaped inside double quotes, `%`
/// doubled so it is not a field code); the value is then a string, whose
/// own escaping doubles every backslash. A newline cannot be expressed.
fn desktop_exec_arg(path: &Path) -> Result<String> {
    let raw = path.to_string_lossy();
    if raw.contains(['\n', '\r']) {
        bail!("cannot write a launcher for a path with a line break: {raw:?}");
    }
    let mut quoted = String::from("\"");
    for c in raw.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    Ok(quoted.replace('\\', "\\\\"))
}

fn macos_plan(roots: &Roots, launch: &Launch) -> Result<Plan> {
    let marker = marker(launch);
    let app = roots.data.join("Acari.app");
    let contents = app.join("Contents");
    let (wrapper, target) = match launch {
        Launch::Installed(exe) => ("acari-desktop", shell_quote(exe)),
        Launch::Packaged(_) => ("launch-acari", "\"$(dirname \"$0\")/acari\"".to_string()),
    };
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- {marker} -->
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>Acarí</string>
  <key>CFBundleExecutable</key><string>{wrapper}</string>
  <key>CFBundleIconFile</key><string>acari</string>
  <key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>Acarí</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{version}</string>
  <key>CFBundleVersion</key><string>{version}</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#,
        version = env!("CARGO_PKG_VERSION"),
    );
    let script = format!(
        "#!/bin/sh\n# {marker}: opens the acari desktop app.\nexec {target} --desktop \"$@\"\n"
    );
    let mut plan = Plan {
        files: vec![
            LauncherFile {
                path: contents.join("Info.plist"),
                contents: plist.into_bytes(),
                executable: false,
                marked: true,
            },
            LauncherFile {
                path: contents.join("MacOS").join(wrapper),
                contents: script.into_bytes(),
                executable: true,
                marked: true,
            },
            LauncherFile {
                path: contents.join("Resources/acari.icns"),
                contents: ICON_ICNS.to_vec(),
                executable: false,
                marked: false,
            },
        ],
        owned_dirs: vec![
            contents.join("Resources"),
            contents.join("MacOS"),
            contents.clone(),
            app,
        ],
        shortcut: None,
    };
    if let Launch::Packaged(exe) = launch {
        plan.files
            .extend(packaged_binaries(exe, &contents.join("MacOS"))?);
    }
    Ok(plan)
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

fn windows_plan(roots: &Roots, exe: &Path) -> Plan {
    let icon = roots.local.join("acari.ico");
    Plan {
        files: vec![LauncherFile {
            path: icon.clone(),
            contents: ICON_ICO.to_vec(),
            executable: false,
            marked: false,
        }],
        owned_dirs: Vec::new(),
        shortcut: Some(Shortcut {
            path: roots
                .data
                .join(r"Microsoft\Windows\Start Menu\Programs\Acarí.lnk"),
            // The desktop app directly: it is a GUI executable, so the Start
            // Menu entry opens no console window.
            target: desktop_sibling(exe),
            icon,
        }),
    }
}

#[cfg(test)]
fn carries_marker(path: &Path) -> Option<bool> {
    std::fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).contains(MARKER))
}

/// True when the bytes are one of the icons acari ships. A foreign file at an
/// icon path must never be mistaken for acari's just because the launcher is
/// installed.
fn known_icon(bytes: &[u8]) -> bool {
    [ICON_SVG, ICON_PNG_256, ICON_PNG_512, ICON_ICNS, ICON_ICO].contains(&bytes)
}

/// A file that exists and that acari cannot show it wrote. Marked files must
/// carry the marker. Icons are acari's when their bytes are a known acari
/// icon; a replaced icon is foreign even when the launcher is installed.
fn foreign(file: &LauncherFile) -> bool {
    let Ok(existing) = std::fs::read(&file.path) else {
        return false;
    };
    if file.marked {
        return !String::from_utf8_lossy(&existing).contains(MARKER);
    }
    existing != file.contents && !known_icon(&existing)
}

/// The Windows shortcut is written by PowerShell, so its content is unknown.
/// Ownership comes from the sidecar manifest acari writes after creating it:
/// a shortcut without a matching manifest predates the manifest (or belongs to
/// another app) and is never overwritten or removed.
fn shortcut_manifest_path(shortcut: &Shortcut) -> PathBuf {
    let mut path = shortcut.path.clone().into_os_string();
    path.push(SHORTCUT_MANIFEST_SUFFIX);
    PathBuf::from(path)
}

/// FNV-1a: a stable integrity marker, not a cryptographic signature. It only
/// has to tell whether the shortcut acari wrote still has the same bytes.
fn shortcut_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn shortcut_manifest(shortcut: &Shortcut) -> Result<String> {
    let bytes = std::fs::read(&shortcut.path)
        .with_context(|| format!("could not read {}", shortcut.path.display()))?;
    Ok(format!(
        "{SHORTCUT_MANIFEST_MARKER}\nfnv1a64={:016x}\nbytes={}\n",
        shortcut_hash(&bytes),
        bytes.len()
    ))
}

/// The hash and length recorded in a sidecar acari wrote. A file without the
/// marker, or missing either field, is not acari's manifest.
fn parse_shortcut_manifest(manifest: &str) -> Option<(u64, u64)> {
    let mut lines = manifest.lines();
    if lines.next() != Some(SHORTCUT_MANIFEST_MARKER) {
        return None;
    }
    let mut hash = None;
    let mut length = None;
    for line in lines {
        if let Some(value) = line.strip_prefix("fnv1a64=") {
            hash = u64::from_str_radix(value, 16).ok();
        }
        if let Some(value) = line.strip_prefix("bytes=") {
            length = value.parse::<u64>().ok();
        }
    }
    Some((hash?, length?))
}

/// A sidecar is acari's when its own bytes say so, even if the shortcut it
/// described is gone. It proves nothing about the shortcut, but it keeps a
/// foreign file at the manifest path from being overwritten.
fn manifest_is_ours(shortcut: &Shortcut) -> bool {
    std::fs::read_to_string(shortcut_manifest_path(shortcut))
        .ok()
        .and_then(|manifest| parse_shortcut_manifest(&manifest))
        .is_some()
}

/// Only a sidecar acari wrote, matching the shortcut on disk, proves ownership.
fn shortcut_is_ours(shortcut: &Shortcut) -> bool {
    let Ok(bytes) = std::fs::read(&shortcut.path) else {
        return false;
    };
    let Some((hash, length)) = std::fs::read_to_string(shortcut_manifest_path(shortcut))
        .ok()
        .and_then(|manifest| parse_shortcut_manifest(&manifest))
    else {
        return false;
    };
    hash == shortcut_hash(&bytes) && length == bytes.len() as u64
}

fn write_shortcut_manifest(shortcut: &Shortcut) -> Result<()> {
    let manifest = shortcut_manifest(shortcut)?;
    let path = shortcut_manifest_path(shortcut);
    let dir = path.parent().context("shortcut manifest has no parent")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, manifest.as_bytes())?;
    tmp.persist(&path)
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(())
}

pub fn install(plan: &Plan) -> Result<()> {
    if let Some(file) = plan.files.iter().find(|f| foreign(f)) {
        bail!(
            "{} exists and was not created by acari; move it away first",
            file.path.display()
        );
    }
    if let Some(shortcut) = &plan.shortcut {
        if shortcut.path.exists() && !shortcut_is_ours(shortcut) {
            bail!(
                "{} exists and was not created by acari (or predates its ownership manifest); move it away first",
                shortcut.path.display()
            );
        }
        let manifest = shortcut_manifest_path(shortcut);
        if manifest.exists() && !manifest_is_ours(shortcut) {
            bail!(
                "{} exists and was not created by acari; move it away first",
                manifest.display()
            );
        }
    }
    for file in &plan.files {
        let dir = file.path.parent().context("launcher path has no parent")?;
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        std::io::Write::write_all(&mut tmp, &file.contents)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if file.executable { 0o755 } else { 0o644 };
            tmp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        tmp.persist(&file.path)
            .with_context(|| format!("could not write {}", file.path.display()))?;
    }
    if let Some(shortcut) = &plan.shortcut {
        publish_shortcut(shortcut, create_shortcut)?;
    }
    Ok(())
}

/// Create the shortcut and then its ownership manifest. The manifest is what
/// proves acari wrote the shortcut, so a shortcut published without it would
/// be treated as foreign on every later run. If the manifest cannot be
/// written, put back the previous installation (or remove the shortcut just
/// created) and report the failure.
fn publish_shortcut(
    shortcut: &Shortcut,
    create: impl FnOnce(&Shortcut) -> Result<()>,
) -> Result<()> {
    let manifest = shortcut_manifest_path(shortcut);
    let previous = if shortcut_is_ours(shortcut) {
        let bytes = std::fs::read(&shortcut.path).ok();
        let manifest_bytes = std::fs::read(&manifest).ok();
        bytes.map(|bytes| (bytes, manifest_bytes))
    } else {
        None
    };
    create(shortcut)?;
    if let Err(error) = write_shortcut_manifest(shortcut) {
        match previous {
            Some((bytes, manifest_bytes)) => {
                let _ = std::fs::write(&shortcut.path, bytes);
                if let Some(bytes) = manifest_bytes {
                    let _ = std::fs::write(&manifest, bytes);
                } else {
                    let _ = std::fs::remove_file(&manifest);
                }
            }
            None => {
                let _ = std::fs::remove_file(&shortcut.path);
                let _ = std::fs::remove_file(&manifest);
            }
        }
        return Err(error);
    }
    Ok(())
}

pub fn uninstall(plan: &Plan) -> Result<Vec<PathBuf>> {
    if let Some(file) = plan.files.iter().find(|f| foreign(f)) {
        bail!(
            "{} was not created by acari; nothing was removed",
            file.path.display()
        );
    }
    let shortcut_ours = plan.shortcut.as_ref().is_some_and(shortcut_is_ours);
    let mut removed = Vec::new();
    for file in &plan.files {
        match std::fs::remove_file(&file.path) {
            Ok(()) => removed.push(file.path.clone()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| format!("could not remove {}", file.path.display()));
            }
        }
    }
    if let Some(shortcut) = &plan.shortcut
        && shortcut_ours
    {
        match std::fs::remove_file(&shortcut.path) {
            Ok(()) => removed.push(shortcut.path.clone()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("could not remove {}", shortcut.path.display()));
            }
        }
        let manifest = shortcut_manifest_path(shortcut);
        match std::fs::remove_file(&manifest) {
            Ok(()) => removed.push(manifest),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| format!("could not remove {}", manifest.display()));
            }
        }
    }
    for dir in &plan.owned_dirs {
        // Only empty folders go: anything else in the bundle stays.
        let _ = std::fs::remove_dir(dir);
    }
    Ok(removed)
}

/// Paths travel as environment variables, never inside the script text.
fn create_shortcut(shortcut: &Shortcut) -> Result<()> {
    if let Some(dir) = shortcut.path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let script = "$s = (New-Object -ComObject WScript.Shell).CreateShortcut($env:ACARI_LNK); \
                  $s.TargetPath = $env:ACARI_EXE; \
                  $s.IconLocation = $env:ACARI_ICO; $s.Description = 'Acari disk analyzer'; $s.Save()";
    let status = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("ACARI_LNK", &shortcut.path)
        .env("ACARI_EXE", &shortcut.target)
        .env("ACARI_ICO", &shortcut.icon)
        .status()
        .context("PowerShell is required to create the Start Menu shortcut")?;
    if !status.success() {
        bail!("PowerShell could not create {}", shortcut.path.display());
    }
    Ok(())
}

/// Ask the desktop to pick up the new entry and icon; failures are harmless.
pub fn refresh(platform: Platform, roots: &Roots) {
    let quiet = |program: &str, args: &[&std::ffi::OsStr]| {
        let _ = std::process::Command::new(program)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    };
    match platform {
        Platform::Linux => {
            let apps = roots.data.join("applications");
            quiet("update-desktop-database", &[apps.as_os_str()]);
            let icons = roots.data.join("icons/hicolor");
            quiet(
                "gtk-update-icon-cache",
                &["-f".as_ref(), "-t".as_ref(), icons.as_os_str()],
            );
        }
        Platform::MacOs => {
            let app = roots.data.join("Acari.app");
            quiet(
                "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",
                &["-f".as_ref(), app.as_os_str()],
            );
        }
        Platform::Windows => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots(dir: &Path) -> Roots {
        Roots {
            home: dir.to_path_buf(),
            data: dir.join("data"),
            local: dir.join("local"),
        }
    }

    #[test]
    fn linux_entry_quotes_the_binary_and_matches_the_window_class() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(
            Platform::Linux,
            &roots(dir.path()),
            &Launch::Installed("/opt/my apps/100%/acari".into()),
        )
        .unwrap();
        let entry = String::from_utf8(plan.files[0].contents.clone()).unwrap();
        assert!(entry.contains("Exec=\"/opt/my apps/100%%/acari\" --desktop\n"));
        assert!(entry.contains("StartupWMClass=acari\n"));
        assert!(entry.contains("Icon=acari\n"));
        assert!(
            plan.files[0]
                .path
                .ends_with("data/applications/acari.desktop")
        );
    }

    #[test]
    fn desktop_exec_escapes_reserved_characters() {
        // Quoting rule, then string escaping: every backslash doubled.
        assert_eq!(
            desktop_exec_arg(Path::new(r#"/a"b`c$d\e"#)).unwrap(),
            r#""/a\\"b\\`c\\$d\\\\e""#
        );
        assert!(desktop_exec_arg(Path::new("/a\nb")).is_err());
    }

    #[test]
    fn macos_script_quotes_paths_with_single_quotes() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(
            Platform::MacOs,
            &roots(dir.path()),
            &Launch::Installed("/Users/o'neil/bin/acari".into()),
        )
        .unwrap();
        let script = String::from_utf8(plan.files[1].contents.clone()).unwrap();
        assert!(script.contains(r"exec '/Users/o'\''neil/bin/acari' --desktop"));
        assert!(plan.files[1].executable);
        let plist = String::from_utf8(plan.files[0].contents.clone()).unwrap();
        assert!(plist.contains("<string>acari-desktop</string>"));
        assert!(plist.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn windows_plan_places_a_start_menu_shortcut_with_the_icon() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(
            Platform::Windows,
            &roots(dir.path()),
            &Launch::Installed(r"C:\Users\u\.local\bin\acari.exe".into()),
        )
        .unwrap();
        let shortcut = plan.shortcut.unwrap();
        assert!(shortcut.path.to_string_lossy().ends_with("Acarí.lnk"));
        assert_eq!(shortcut.icon, plan.files[0].path);
    }

    fn windows_shortcut_plan(dir: &Path) -> Plan {
        plan(
            Platform::Windows,
            &roots(dir),
            &Launch::Installed(r"C:\Users\u\.local\bin\acari.exe".into()),
        )
        .unwrap()
    }

    #[test]
    fn shortcut_without_a_manifest_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let plan = windows_shortcut_plan(dir.path());
        let shortcut = plan.shortcut.as_ref().unwrap();
        std::fs::create_dir_all(shortcut.path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(plan.files[0].path.parent().unwrap()).unwrap();
        std::fs::write(&shortcut.path, b"shortcut from an older acari").unwrap();
        // acari's own icon used to be enough to claim the shortcut; it is not.
        std::fs::write(&plan.files[0].path, &plan.files[0].contents).unwrap();

        assert!(!shortcut_is_ours(shortcut));
        let error = install(&plan).unwrap_err().to_string();
        assert!(error.contains("ownership manifest"), "{error}");
        assert_eq!(
            std::fs::read(&shortcut.path).unwrap(),
            b"shortcut from an older acari",
            "an older shortcut must never be overwritten"
        );
    }

    #[test]
    fn a_matching_manifest_proves_acari_wrote_the_shortcut() {
        let dir = tempfile::tempdir().unwrap();
        let plan = windows_shortcut_plan(dir.path());
        let shortcut = plan.shortcut.as_ref().unwrap();
        std::fs::create_dir_all(shortcut.path.parent().unwrap()).unwrap();
        std::fs::write(&shortcut.path, b"acari shortcut").unwrap();
        write_shortcut_manifest(shortcut).unwrap();

        assert!(shortcut_is_ours(shortcut));
        // A shortcut replaced after install is no longer acari's.
        std::fs::write(&shortcut.path, b"replaced after install").unwrap();
        assert!(!shortcut_is_ours(shortcut));
    }

    #[test]
    fn a_foreign_manifest_blocks_install_even_without_a_shortcut() {
        let dir = tempfile::tempdir().unwrap();
        let plan = windows_shortcut_plan(dir.path());
        let shortcut = plan.shortcut.as_ref().unwrap();
        let manifest = shortcut_manifest_path(shortcut);
        std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        std::fs::write(&manifest, b"someone else's notes").unwrap();

        let error = install(&plan).unwrap_err().to_string();
        assert!(error.contains("was not created by acari"), "{error}");
        assert!(
            !shortcut.path.exists(),
            "a refused install must create nothing"
        );
        assert_eq!(
            std::fs::read(&manifest).unwrap(),
            b"someone else's notes",
            "a manifest acari cannot claim must never be overwritten"
        );
    }

    #[test]
    fn a_failed_manifest_write_removes_the_new_shortcut() {
        let dir = tempfile::tempdir().unwrap();
        let plan = windows_shortcut_plan(dir.path());
        let shortcut = plan.shortcut.as_ref().unwrap();
        let manifest = shortcut_manifest_path(shortcut);
        std::fs::create_dir_all(shortcut.path.parent().unwrap()).unwrap();
        // A directory where the manifest belongs makes the write fail.
        std::fs::create_dir_all(&manifest).unwrap();

        let error = publish_shortcut(shortcut, |shortcut| {
            std::fs::write(&shortcut.path, b"new shortcut")?;
            Ok(())
        })
        .unwrap_err();
        assert!(error.to_string().contains("could not write"), "{error}");
        assert!(
            !shortcut.path.exists(),
            "a shortcut without its manifest must not be left behind"
        );

        // A retry finds neither a shortcut nor a manifest to call foreign.
        std::fs::remove_dir(&manifest).unwrap();
        publish_shortcut(shortcut, |shortcut| {
            std::fs::write(&shortcut.path, b"new shortcut")?;
            Ok(())
        })
        .unwrap();
        assert!(shortcut_is_ours(shortcut));
    }

    #[test]
    fn uninstall_keeps_a_shortcut_it_cannot_prove_it_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let plan = windows_shortcut_plan(dir.path());
        let shortcut = plan.shortcut.as_ref().unwrap();
        std::fs::create_dir_all(shortcut.path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(plan.files[0].path.parent().unwrap()).unwrap();
        std::fs::write(&shortcut.path, b"shortcut from an older acari").unwrap();
        std::fs::write(&plan.files[0].path, &plan.files[0].contents).unwrap();

        uninstall(&plan).unwrap();
        assert!(
            shortcut.path.exists(),
            "uninstall must not remove a shortcut it cannot prove it wrote"
        );
        assert!(!shortcut_manifest_path(shortcut).exists());
    }

    #[test]
    fn uninstall_removes_acari_shortcut_with_its_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let plan = windows_shortcut_plan(dir.path());
        let shortcut = plan.shortcut.as_ref().unwrap();
        std::fs::create_dir_all(shortcut.path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(plan.files[0].path.parent().unwrap()).unwrap();
        std::fs::write(&shortcut.path, b"acari shortcut").unwrap();
        std::fs::write(&plan.files[0].path, &plan.files[0].contents).unwrap();
        write_shortcut_manifest(shortcut).unwrap();

        let removed = uninstall(&plan).unwrap();
        assert!(!shortcut.path.exists());
        assert!(!shortcut_manifest_path(shortcut).exists());
        assert!(removed.contains(&shortcut.path));
    }

    #[cfg(unix)]
    #[test]
    fn install_then_uninstall_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let roots = roots(dir.path());
        for platform in [Platform::Linux, Platform::MacOs] {
            let plan = plan(
                platform,
                &roots,
                &Launch::Installed("/usr/local/bin/acari".into()),
            )
            .unwrap();
            install(&plan).unwrap();
            install(&plan).unwrap();
            assert!(plan.files.iter().all(|f| f.path.is_file()));
            let removed = uninstall(&plan).unwrap();
            assert_eq!(removed.len(), plan.files.len());
            assert!(plan.files.iter().all(|f| !f.path.exists()));
            assert!(!roots.data.join("Acari.app").exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn packages_carry_both_binaries_and_launch_the_cli_from_inside() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("acari-built");
        std::fs::write(&exe, b"binary").unwrap();
        let out = dir.path().join("pkg");
        let linux = Roots {
            home: out.clone(),
            data: out.join("usr/share"),
            local: out.clone(),
        };
        assert!(plan(Platform::Linux, &linux, &Launch::Packaged(exe.clone())).is_err());
        std::fs::write(desktop_sibling(&exe), b"desktop binary").unwrap();
        let plan_linux = plan(Platform::Linux, &linux, &Launch::Packaged(exe.clone())).unwrap();
        install(&plan_linux).unwrap();
        assert_eq!(std::fs::read(out.join("usr/bin/acari")).unwrap(), b"binary");
        assert_eq!(
            std::fs::read(out.join("usr/bin/acari-desktop")).unwrap(),
            b"desktop binary"
        );
        let entry =
            std::fs::read_to_string(out.join("usr/share/applications/acari.desktop")).unwrap();
        assert!(entry.contains("Exec=acari --desktop\n"));

        let mac = Roots {
            home: out.clone(),
            data: out.clone(),
            local: out.clone(),
        };
        let plan_mac = plan(Platform::MacOs, &mac, &Launch::Packaged(exe)).unwrap();
        install(&plan_mac).unwrap();
        let macos = out.join("Acari.app/Contents/MacOS");
        assert_eq!(std::fs::read(macos.join("acari")).unwrap(), b"binary");
        assert_eq!(
            std::fs::read(macos.join("acari-desktop")).unwrap(),
            b"desktop binary"
        );
        let plist = std::fs::read_to_string(macos.join("../Info.plist")).unwrap();
        assert!(plist.contains("<key>CFBundleExecutable</key><string>launch-acari</string>"));
        let script = std::fs::read_to_string(macos.join("launch-acari")).unwrap();
        assert!(script.contains(r#"exec "$(dirname "$0")/acari" --desktop"#));
        assert!(plan(Platform::Windows, &mac, &Launch::Packaged("x".into())).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn foreign_icons_survive_uninstall_and_block_install() {
        let dir = tempfile::tempdir().unwrap();
        let roots = roots(dir.path());
        let plan = plan(
            Platform::Linux,
            &roots,
            &Launch::Installed("/usr/bin/acari".into()),
        )
        .unwrap();
        let icon = &plan.files[2].path;
        std::fs::create_dir_all(icon.parent().unwrap()).unwrap();
        std::fs::write(icon, b"someone else's icon").unwrap();
        assert!(uninstall(&plan).is_err());
        assert!(install(&plan).is_err());
        assert_eq!(std::fs::read(icon).unwrap(), b"someone else's icon");
        // An icon identical to acari's is acari's.
        std::fs::write(icon, &plan.files[2].contents).unwrap();
        install(&plan).unwrap();
        // Replacing an installed icon makes it foreign again.
        std::fs::write(icon, b"replaced after install").unwrap();
        assert!(install(&plan).is_err());
        assert!(uninstall(&plan).is_err());
        assert_eq!(
            std::fs::read(icon).unwrap(),
            b"replaced after install",
            "a replaced icon must never be overwritten or deleted"
        );
        std::fs::write(icon, &plan.files[2].contents).unwrap();
        uninstall(&plan).unwrap();
        assert!(!icon.exists());
    }

    #[cfg(unix)]
    #[test]
    fn install_and_uninstall_leave_a_packaged_app_alone() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("acari-built");
        std::fs::write(&exe, b"binary").unwrap();
        std::fs::write(desktop_sibling(&exe), b"desktop binary").unwrap();
        let mac = Roots {
            home: dir.path().into(),
            data: dir.path().into(),
            local: dir.path().into(),
        };
        install(&plan(Platform::MacOs, &mac, &Launch::Packaged(exe)).unwrap()).unwrap();
        let installed = plan(
            Platform::MacOs,
            &mac,
            &Launch::Installed("/usr/local/bin/acari".into()),
        )
        .unwrap();
        assert!(install(&installed).is_err());
        assert!(uninstall(&installed).is_err());
        assert!(dir.path().join("Acari.app/Contents/MacOS/acari").is_file());
        assert_eq!(
            carries_marker(&dir.path().join("Acari.app/Contents/Info.plist")),
            Some(false)
        );
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_reports_a_file_it_could_not_remove() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let roots = roots(dir.path());
        let plan = plan(
            Platform::Linux,
            &roots,
            &Launch::Installed("/usr/bin/acari".into()),
        )
        .unwrap();
        install(&plan).unwrap();
        let entry = &plan.files[0];
        let parent = entry.path.parent().unwrap();
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = uninstall(&plan);
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err(), "a failed removal must not report success");
        assert!(entry.path.exists());
    }

    #[test]
    fn files_written_by_someone_else_are_never_replaced_or_removed() {
        let dir = tempfile::tempdir().unwrap();
        let roots = roots(dir.path());
        let plan = plan(
            Platform::Linux,
            &roots,
            &Launch::Installed("/usr/bin/acari".into()),
        )
        .unwrap();
        std::fs::create_dir_all(plan.files[0].path.parent().unwrap()).unwrap();
        std::fs::write(&plan.files[0].path, "[Desktop Entry]\nName=Mine\n").unwrap();
        assert!(install(&plan).is_err());
        assert!(uninstall(&plan).is_err());
        assert_eq!(
            std::fs::read_to_string(&plan.files[0].path).unwrap(),
            "[Desktop Entry]\nName=Mine\n"
        );
    }
}
