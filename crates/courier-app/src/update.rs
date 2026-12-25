//! Updates from the project's GitHub releases.
//!
//! The release build bakes in the repository (`COURIER_UPDATE_REPO`), so a
//! build from source never offers to replace itself. A check reads the newest
//! release; the download, matching how this copy was installed, starts only
//! when the user asks. It is checked against the release's SHA256SUMS, then
//! handed to the package manager through `pkexec`, or swapped in place for an
//! AppImage or an unpacked archive.

use courier_ipc::{ErrorCode, Event, IpcError, UpdateInfo, UpdatePhase};
use gtk::{gio, glib, prelude::*};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    sync::OnceLock,
    time::Duration,
};

use crate::{bridge, desktop, shell::Shell};

/// The release tag when CI built this, else the crate version.
pub const VERSION: &str = match option_env!("COURIER_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// `owner/name` on GitHub.
const REPO: Option<&str> = option_env!("COURIER_UPDATE_REPO");
/// Serves both the API and the downloads instead of GitHub, to test updates
/// against a local server. Set at build time only.
const TEST_SERVER: Option<&str> = option_env!("COURIER_UPDATE_SERVER");

const FIRST_CHECK: Duration = Duration::from_secs(10);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
const MAX_LISTING: u64 = 4 * 1024 * 1024;
const MAX_DOWNLOAD: u64 = 1024 * 1024 * 1024;
const SUMS: &str = "SHA256SUMS";

// ---- How this copy was installed ------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Install {
    Deb,
    Rpm,
    Arch,
    /// The AppImage file itself.
    AppImage(PathBuf),
    /// The program inside an unpacked archive.
    Archive(PathBuf),
    /// Someone else's package, or an image-based system: link to the release.
    Other,
}

struct Origin {
    /// What starts Courier again, also after the file has been replaced.
    launch: PathBuf,
    install: Install,
}

fn origin() -> &'static Origin {
    static ORIGIN: OnceLock<Origin> = OnceLock::new();
    ORIGIN.get_or_init(|| {
        let exe = std::env::current_exe().unwrap_or_else(|_| "courier".into());
        let env = |name| std::env::var_os(name).map(PathBuf::from);
        if let Some(image) = own_appimage(&exe, env("APPIMAGE"), env("APPDIR")) {
            return Origin {
                launch: image.clone(),
                install: Install::AppImage(image),
            };
        }
        let install = if Path::new("/run/ostree-booted").exists() {
            Install::Other
        } else {
            marked(&exe)
        };
        Origin {
            launch: exe,
            install,
        }
    })
}

/// Remember where Courier runs from. Called first thing: after an update,
/// `/proc/self/exe` names a deleted file.
pub fn init() {
    origin();
}

pub fn launch_path() -> &'static Path {
    &origin().launch
}

/// `APPIMAGE` is inherited, so another program's AppImage may have set it.
fn own_appimage(exe: &Path, image: Option<PathBuf>, dir: Option<PathBuf>) -> Option<PathBuf> {
    let image = image?;
    (image.is_absolute() && exe.starts_with(dir?)).then_some(image)
}

/// Each package carries a file that names its kind.
fn marked(exe: &Path) -> Install {
    let Some(dir) = exe.parent() else {
        return Install::Other;
    };
    let read = |path: PathBuf| fs::read_to_string(path).unwrap_or_default();
    if read(dir.join("courier.package")).trim() == "archive" {
        return Install::Archive(exe.to_owned());
    }
    match read(dir.join("../share/courier/package")).trim() {
        "deb" => Install::Deb,
        "rpm" => Install::Rpm,
        "arch" => Install::Arch,
        _ => Install::Other,
    }
}

/// The release file for this kind of install. Must match packaging/build.sh.
fn asset_name(install: &Install, version: &Version) -> Option<String> {
    let arch = std::env::consts::ARCH;
    Some(match install {
        Install::Deb => {
            let arch = match arch {
                "x86_64" => "amd64",
                "aarch64" => "arm64",
                other => other,
            };
            format!("courier_{version}_{arch}.deb")
        }
        Install::Rpm => format!("courier-{version}-1.{arch}.rpm"),
        Install::Arch => format!("courier-{version}-1-{arch}.pkg.tar.zst"),
        Install::AppImage(_) => format!("Courier-{version}-{arch}.AppImage"),
        Install::Archive(_) => format!("courier-{version}-linux-{arch}.tar.gz"),
        Install::Other => return None,
    })
}

// ---- Looking for a release ------------------------------------------------

#[derive(Deserialize)]
struct Listing {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct Release {
    version: Version,
    page: String,
    file: Option<File>,
}

#[derive(Clone, Debug, PartialEq)]
struct File {
    name: String,
    size: u64,
    url: String,
    sums: String,
}

#[derive(Debug, PartialEq)]
enum Found {
    Newer(Release),
    Nothing,
    /// Published, but CI is still building the files.
    NotReady(Version),
}

/// The addresses are built here, not taken from the reply. The tag is safe in
/// a URL because it parsed as a version.
fn judge(
    listing: &Listing,
    current: &Version,
    install: &Install,
    web: &str,
    repo: &str,
) -> Result<Found, String> {
    let tag = &listing.tag_name;
    let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag))
        .map_err(|_| "The newest release has no usable version number.".to_owned())?;
    if version <= *current {
        return Ok(Found::Nothing);
    }
    let page = format!("{web}/{repo}/releases/tag/{tag}");
    let Some(name) = asset_name(install, &version) else {
        return Ok(Found::Newer(Release {
            version,
            page,
            file: None,
        }));
    };
    let size = |name: &str| listing.assets.iter().find(|a| a.name == name);
    // SHA256SUMS is uploaded last, so its presence means the rest is there.
    let (Some(asset), Some(_)) = (size(&name), size(SUMS)) else {
        return Ok(Found::NotReady(version));
    };
    let base = format!("{web}/{repo}/releases/download/{tag}");
    Ok(Found::Newer(Release {
        file: Some(File {
            size: asset.size,
            url: format!("{base}/{name}"),
            sums: format!("{base}/{SUMS}"),
            name,
        }),
        version,
        page,
    }))
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(TEST_SERVER.is_none())
        .user_agent(format!("courier/{VERSION}"))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(30 * 60)))
        .build()
        .into()
}

const OFFLINE: &str = "Couldn't reach GitHub. Check your connection and try again.";

fn get(url: &str, limit: u64) -> Result<String, String> {
    let mut reply = agent().get(url).call().map_err(|e| {
        tracing::warn!(error = %e, "update request failed");
        OFFLINE.to_owned()
    })?;
    reply
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_string()
        .map_err(|e| {
            tracing::warn!(error = %e, "update reply unreadable");
            OFFLINE.to_owned()
        })
}

fn look(repo: &str) -> Result<Found, String> {
    let api = TEST_SERVER.unwrap_or("https://api.github.com");
    let web = TEST_SERVER.unwrap_or("https://github.com");
    let text = get(&format!("{api}/repos/{repo}/releases/latest"), MAX_LISTING)?;
    let listing: Listing = serde_json::from_str(&text).map_err(|_| OFFLINE.to_owned())?;
    let current = Version::parse(VERSION).map_err(|e| e.to_string())?;
    judge(&listing, &current, &origin().install, web, repo)
}

// ---- Downloading ----------------------------------------------------------

/// The hash of `name` in `sha256sum` output.
fn expected_hash<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once("  ")?;
        (file == name && hash.len() == 64).then_some(hash)
    })
}

/// Fetch the file to `target` and check it. Nothing is left behind on failure.
fn download(file: &File, target: &Path, progress: impl Fn(u8)) -> Result<(), String> {
    let result = (|| {
        if file.size == 0 || file.size > MAX_DOWNLOAD {
            return Err("The update has an unexpected size.".to_owned());
        }
        let sums = get(&file.sums, MAX_LISTING)?;
        let expected = expected_hash(&sums, &file.name)
            .ok_or("The release has no checksum for this file, so it wasn't installed.")?;
        let mut reply = agent().get(&file.url).call().map_err(|e| {
            tracing::warn!(error = %e, "update download failed");
            OFFLINE.to_owned()
        })?;
        let mut body = reply.body_mut().as_reader().take(file.size + 1);
        let disk = |e: std::io::Error| format!("Couldn't save the update: {e}");
        let mut out = fs::File::create(target).map_err(disk)?;
        let (mut hash, mut done, mut shown) = (Sha256::new(), 0u64, 0u8);
        let mut buffer = vec![0; 128 * 1024];
        loop {
            let n = body.read(&mut buffer).map_err(|e| {
                tracing::warn!(error = %e, "update download broke off");
                "The download broke off. Try again.".to_owned()
            })?;
            if n == 0 {
                break;
            }
            out.write_all(&buffer[..n]).map_err(disk)?;
            hash.update(&buffer[..n]);
            done += n as u64;
            let percent = (done * 100 / file.size).min(100) as u8;
            if percent != shown {
                shown = percent;
                progress(percent);
            }
        }
        out.sync_all().map_err(disk)?;
        let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if done != file.size || !actual.eq_ignore_ascii_case(expected) {
            return Err("The download is damaged, so it wasn't installed. Try again.".into());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(target);
    }
    result
}

// ---- Installing -----------------------------------------------------------

/// A file beside `target`, so that renaming it into place is atomic.
fn beside(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!(".{name}.update"))
}

/// Where the download goes.
fn download_path(install: &Install, name: &str) -> PathBuf {
    match install {
        Install::AppImage(image) => beside(image),
        _ => desktop::private_dir(glib::user_cache_dir(), "updates").join(name),
    }
}

/// Run the new program once before trusting it with the place of the old one.
fn check_runs(program: &Path, version: &Version) -> Result<(), String> {
    let output = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("The new version doesn't start: {e}"))?;
    if String::from_utf8_lossy(&output.stdout).trim() == format!("courier {version}") {
        return Ok(());
    }
    tracing::error!(stderr = %String::from_utf8_lossy(&output.stderr), "new version check failed");
    Err("The new version doesn't start on this system, so the old one was kept.".into())
}

fn swap_in(new: &Path, target: &Path, version: &Version) -> Result<(), String> {
    let result = fs::set_permissions(new, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("Couldn't prepare the update: {e}"))
        .and_then(|()| check_runs(new, version))
        .and_then(|()| {
            fs::rename(new, target).map_err(|e| format!("Couldn't replace Courier: {e}"))
        });
    if result.is_err() {
        let _ = fs::remove_file(new);
    }
    result
}

/// The package manager command, without `pkexec`.
fn package_command(install: &Install, file: &Path, has: impl Fn(&str) -> bool) -> Option<Command> {
    let (program, args): (&str, &[&str]) = match install {
        Install::Deb => ("/usr/bin/apt-get", &["install", "-y"]),
        Install::Arch => ("/usr/bin/pacman", &["-U", "--noconfirm"]),
        Install::Rpm if has("/usr/bin/dnf") => ("/usr/bin/dnf", &["install", "-y"]),
        Install::Rpm => (
            "/usr/bin/zypper",
            &["--non-interactive", "install", "--allow-unsigned-rpm"],
        ),
        _ => return None,
    };
    if !has(program) {
        return None;
    }
    let mut command = Command::new("pkexec");
    command.arg(program).args(args).arg(file);
    Some(command)
}

fn install_package(install: &Install, file: &Path) -> Result<(), String> {
    let mut command = package_command(install, file, |p| Path::new(p).exists())
        .ok_or("Courier couldn't find this system's package manager.")?;
    let output = command.stdin(Stdio::null()).output().map_err(|e| {
        tracing::warn!(error = %e, "pkexec did not start");
        "Installing needs pkexec (polkit), which isn't available here.".to_owned()
    })?;
    if output.status.success() {
        return Ok(());
    }
    tracing::error!(
        status = %output.status,
        stdout = %String::from_utf8_lossy(&output.stdout),
        stderr = %String::from_utf8_lossy(&output.stderr),
        "package install failed"
    );
    Err(match output.status.code() {
        Some(126) => "The update wasn't installed because permission wasn't given.",
        Some(127) => "This desktop couldn't ask for your password (no polkit agent).",
        _ => "The package manager couldn't install the update. The log has the details.",
    }
    .into())
}

fn install_file(install: &Install, file: &Path, version: &Version) -> Result<(), String> {
    match install {
        Install::AppImage(image) => swap_in(file, image, version),
        Install::Archive(program) => {
            let new = beside(program);
            let member = format!("courier-{version}-linux-{}/courier", std::env::consts::ARCH);
            let out = fs::File::create(&new)
                .map_err(|e| format!("Couldn't write next to Courier: {e}"))?;
            let unpacked = Command::new("tar")
                .args(["-xzOf"])
                .arg(file)
                .arg(member)
                .stdin(Stdio::null())
                .stdout(out)
                .status()
                .is_ok_and(|s| s.success());
            if !unpacked {
                let _ = fs::remove_file(&new);
                return Err("Couldn't unpack the update.".into());
            }
            swap_in(&new, program, version)
        }
        _ => {
            install_package(install, file)?;
            check_runs(launch_path(), version)
        }
    }
}

// ---- State ----------------------------------------------------------------

#[derive(Default)]
pub struct Updater {
    info: RefCell<Option<UpdateInfo>>,
    release: RefCell<Option<Release>>,
    /// A check or an install is running.
    busy: Cell<bool>,
    /// The version the desktop notification was shown for.
    announced: RefCell<Option<Version>>,
}

fn blank(phase: UpdatePhase) -> UpdateInfo {
    UpdateInfo {
        phase,
        version: None,
        percent: 0,
        message: None,
        can_install: false,
        page: None,
    }
}

impl Updater {
    pub fn info(&self) -> UpdateInfo {
        self.info.borrow().clone().unwrap_or_else(|| {
            blank(if REPO.is_some() {
                UpdatePhase::Idle
            } else {
                UpdatePhase::Off
            })
        })
    }

    /// Info about the found release in some phase.
    fn about(&self, phase: UpdatePhase) -> UpdateInfo {
        let mut info = blank(phase);
        if let Some(r) = self.release.borrow().as_ref() {
            info.version = Some(r.version.to_string());
            info.can_install = r.file.is_some();
            info.page = Some(r.page.clone());
        }
        info
    }
}

fn set(shell: &Shell, info: UpdateInfo) {
    *shell.updater.info.borrow_mut() = Some(info.clone());
    bridge::emit(&shell.web, Event::UpdateChanged(info));
}

/// Check soon after start, then every few hours, while the setting is on.
pub fn start(shell: &Rc<Shell>) {
    if REPO.is_none() {
        return;
    }
    let weak = Rc::downgrade(shell);
    glib::spawn_future_local(async move {
        let mut wait = FIRST_CHECK;
        loop {
            glib::timeout_future(wait).await;
            wait = CHECK_EVERY;
            let Some(shell) = weak.upgrade() else { break };
            if shell.settings().check_updates {
                check(&shell, false).await;
            }
        }
    });
}

/// `asked`: the user pressed the button, so failures are shown too.
pub async fn check(shell: &Rc<Shell>, asked: bool) {
    let updater = &shell.updater;
    let settled = matches!(updater.info().phase, UpdatePhase::Ready);
    let Some(repo) = REPO.filter(|_| !settled) else {
        return;
    };
    if updater.busy.replace(true) {
        return;
    }
    let before = updater.info();
    if asked {
        set(shell, blank(UpdatePhase::Checking));
    }
    let found = gio::spawn_blocking(move || look(repo))
        .await
        .unwrap_or_else(|_| Err("The check stopped unexpectedly.".into()));
    updater.busy.set(false);
    let failed = |message: String| UpdateInfo {
        message: Some(message),
        ..blank(UpdatePhase::Failed)
    };
    match found {
        Ok(Found::Newer(release)) => {
            let version = release.version.clone();
            *updater.release.borrow_mut() = Some(release);
            set(shell, updater.about(UpdatePhase::Available));
            announce(shell, &version);
        }
        Ok(Found::Nothing) => {
            *updater.release.borrow_mut() = None;
            set(shell, blank(UpdatePhase::Current));
        }
        Ok(Found::NotReady(version)) if asked => set(
            shell,
            failed(format!(
                "Courier {version} is out, but its files aren't ready yet. Try again in a few minutes."
            )),
        ),
        Err(message) if asked => set(shell, failed(message)),
        Ok(Found::NotReady(_)) | Err(_) => set(shell, before),
    }
}

/// Once per version, and only when the prompt in the window can't be seen.
fn announce(shell: &Shell, version: &Version) {
    let new = shell.updater.announced.borrow().as_ref() != Some(version);
    *shell.updater.announced.borrow_mut() = Some(version.clone());
    if !new || shell.window.is_active() {
        return;
    }
    let note = gio::Notification::new(&format!("Courier {version} is available"));
    note.set_body(Some("Open Courier to update."));
    note.set_icon(&desktop::notification_icon());
    note.set_default_action("app.present");
    shell.app.send_notification(Some("update"), &note);
}

/// Download and install the release found last. Progress goes out as events.
pub fn install(shell: &Rc<Shell>) -> Result<(), IpcError> {
    let updater = &shell.updater;
    let refuse = |m: &str| Err(IpcError::new(ErrorCode::NotReady, m));
    let release = updater.release.borrow().clone();
    let Some((version, file)) = release.and_then(|r| Some((r.version, r.file?))) else {
        return refuse("There is no update to install.");
    };
    if updater.info().phase == UpdatePhase::Ready || updater.busy.replace(true) {
        return refuse("An update is already on its way.");
    }
    set(shell, updater.about(UpdatePhase::Downloading));
    shell.app.withdraw_notification("update");

    enum Step {
        Percent(u8),
        Installing,
    }
    let (tx, rx) = async_channel::unbounded();
    let shell = shell.clone();
    glib::spawn_future_local(async move {
        let work = gio::spawn_blocking(move || {
            let install = &origin().install;
            let target = download_path(install, &file.name);
            download(&file, &target, |p| {
                let _ = tx.send_blocking(Step::Percent(p));
            })?;
            let _ = tx.send_blocking(Step::Installing);
            let result = install_file(install, &target, &version);
            // Already renamed into place for an AppImage.
            let _ = fs::remove_file(&target);
            result
        });
        while let Ok(step) = rx.recv().await {
            let info = match step {
                Step::Percent(percent) => UpdateInfo {
                    percent,
                    ..shell.updater.about(UpdatePhase::Downloading)
                },
                Step::Installing => shell.updater.about(UpdatePhase::Installing),
            };
            set(&shell, info);
        }
        let result = work
            .await
            .unwrap_or_else(|_| Err("The update stopped unexpectedly.".into()));
        shell.updater.busy.set(false);
        let info = match result {
            Ok(()) => shell.updater.about(UpdatePhase::Ready),
            Err(message) => UpdateInfo {
                message: Some(message),
                ..shell.updater.about(UpdatePhase::Failed)
            },
        };
        set(&shell, info);
    });
    Ok(())
}

/// Quit and start the new version. The new process waits for this one to go,
/// or it would only bring this one's window to the front.
pub fn restart(shell: &Shell) -> Result<(), IpcError> {
    if shell.updater.info().phase != UpdatePhase::Ready {
        return Err(IpcError::new(
            ErrorCode::NotReady,
            "There is no update to finish.",
        ));
    }
    if shell.in_call() {
        return Err(IpcError::new(
            ErrorCode::NotReady,
            "Finish the call first, then restart.",
        ));
    }
    Command::new("/bin/sh")
        .args([
            "-c",
            "n=0; while kill -0 \"$1\" 2>/dev/null && [ $n -lt 100 ]; do sleep 0.2; n=$((n+1)); done; exec \"$0\"",
        ])
        .arg(launch_path())
        .arg(std::process::id().to_string())
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| {
            tracing::error!(error = %e, "restart failed");
            IpcError::new(ErrorCode::Failed, "Couldn't restart. Quit and open Courier again.")
        })?;
    shell.quit();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn listing(tag: &str, assets: &[&str]) -> Listing {
        Listing {
            tag_name: tag.into(),
            assets: assets
                .iter()
                .map(|n| Asset {
                    name: (*n).into(),
                    size: 7,
                })
                .collect(),
        }
    }

    fn judged(tag: &str, assets: &[&str], install: &Install) -> Result<Found, String> {
        judge(
            &listing(tag, assets),
            &v("0.2.0"),
            install,
            "https://github.com",
            "o/r",
        )
    }

    #[test]
    fn only_a_newer_release_counts() {
        for tag in ["v0.2.0", "0.1.9", "v0.2.0-rc.1"] {
            assert_eq!(judged(tag, &[], &Install::Deb), Ok(Found::Nothing));
        }
        assert!(judged("nightly/../x", &[], &Install::Deb).is_err());
        // Not compared as text.
        assert!(matches!(
            judged("v0.10.0", &[], &Install::Other),
            Ok(Found::Newer(_))
        ));
    }

    #[test]
    fn waits_until_ci_has_uploaded_everything() {
        let deb = asset_name(&Install::Deb, &v("0.3.0")).unwrap();
        assert_eq!(
            judged("v0.3.0", &[&deb], &Install::Deb),
            Ok(Found::NotReady(v("0.3.0")))
        );
        let Ok(Found::Newer(release)) = judged("v0.3.0", &[&deb, SUMS], &Install::Deb) else {
            panic!("not found");
        };
        assert_eq!(
            release.file.unwrap().url,
            format!("https://github.com/o/r/releases/download/v0.3.0/{deb}")
        );
    }

    #[test]
    fn unknown_installs_only_get_a_link() {
        let Ok(Found::Newer(release)) = judged("v0.3.0", &[], &Install::Other) else {
            panic!("not found");
        };
        assert_eq!(release.file, None);
        assert_eq!(release.page, "https://github.com/o/r/releases/tag/v0.3.0");
    }

    #[test]
    fn finds_the_right_checksum() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let sums = format!("{a}  x.deb\n{b}  x.deb.old\n");
        assert_eq!(expected_hash(&sums, "x.deb"), Some(a.as_str()));
        assert_eq!(expected_hash(&sums, "deb"), None);
    }

    #[test]
    fn another_programs_appimage_is_ignored() {
        let own = |exe: &str| {
            own_appimage(
                Path::new(exe),
                Some("/home/u/A.AppImage".into()),
                Some("/tmp/.mount_A".into()),
            )
        };
        assert!(own("/tmp/.mount_A/usr/bin/courier").is_some());
        assert_eq!(own("/usr/bin/courier"), None);
    }

    #[test]
    fn install_kind_comes_from_the_marker() {
        let root = std::env::temp_dir().join(format!("courier-marker-{}", std::process::id()));
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("share/courier")).unwrap();
        let exe = root.join("bin/courier");
        assert_eq!(marked(&exe), Install::Other);
        fs::write(root.join("share/courier/package"), "rpm\n").unwrap();
        assert_eq!(marked(&exe), Install::Rpm);
        fs::write(root.join("bin/courier.package"), "archive\n").unwrap();
        assert_eq!(marked(&exe), Install::Archive(exe.clone()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_program_that_does_not_start_is_not_swapped_in() {
        let dir = std::env::temp_dir().join(format!("courier-swap-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (old, new) = (dir.join("courier"), dir.join(".courier.update"));
        fs::write(&old, "old").unwrap();
        fs::write(&new, "#!/bin/sh\necho broken\n").unwrap();
        assert!(swap_in(&new, &old, &v("0.3.0")).is_err());
        assert_eq!(fs::read_to_string(&old).unwrap(), "old");
        assert!(!new.exists());
        fs::write(&new, "#!/bin/sh\necho courier 0.3.0\n").unwrap();
        assert_eq!(swap_in(&new, &old, &v("0.3.0")), Ok(()));
        assert_ne!(fs::read_to_string(&old).unwrap(), "old");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rpm_systems_use_dnf_or_zypper() {
        let program = |has: &'static str| {
            package_command(&Install::Rpm, Path::new("/x.rpm"), move |p| p == has)
                .map(|c| c.get_args().next().unwrap().to_owned())
        };
        assert_eq!(program("/usr/bin/dnf").unwrap(), "/usr/bin/dnf");
        assert_eq!(program("/usr/bin/zypper").unwrap(), "/usr/bin/zypper");
        assert_eq!(program("none"), None);
    }
}
