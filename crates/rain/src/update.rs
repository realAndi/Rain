//! Keeps Rain up to date with its releases on GitHub.
//!
//! Rain looks for a newer release, downloads it and checks that Rain's author
//! signed it. The new version takes the place of this one when Rain quits, so
//! nothing that runs in a terminal is ever interrupted by an update.

use std::{
    ffi::CString,
    fmt, fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use gpui::{App, AsyncApp, BorrowAppContext, Global};
use objc2_foundation::NSProcessInfo;
use serde::Deserialize;

use crate::settings::Settings;

/// Where people find the releases themselves.
pub const RELEASES: &str = "https://github.com/realAndi/Rain/releases";
/// Describes the newest one. Leaves out drafts and early versions.
const LATEST: &str = "https://api.github.com/repos/realAndi/Rain/releases/latest";

/// Who has to have signed a version for Rain to use it, in codesign's language.
/// `bundle.sh --release` holds releases to the same.
const SIGNED_BY_RAIN: &str = include_str!("../../../assets/signed-by-rain.req");

/// Leaves the start of Rain to more urgent work.
const FIRST: Duration = Duration::from_secs(5);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// No release should be larger than this, in bytes.
const LARGEST: &str = "300000000";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u64, u64, u64);

impl Version {
    /// Reads `1.2.3`, `1.2` and the `v1.2.3` of a tag.
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.').map(|part| part.parse().ok());
        let version = Self(parts.next()??, parts.next()??, parts.next().unwrap_or(Some(0))?);
        parts.next().is_none().then_some(version)
    }

    /// The one that is running.
    fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("Cargo.toml has a version")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Step {
    /// Rain hasn't looked yet.
    Waiting,
    /// This copy can't replace itself, for this reason.
    Unable(String),
    Looking,
    Downloading(Version),
    Newest,
    Failed(String),
}

/// What the settings offer to do about updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    Look,
    Restart,
    /// Get it by hand.
    OpenReleases,
}

pub struct Updates {
    step: Step,
    /// A version that is downloaded and checked.
    ready: Option<Version>,
    /// The person asked for it, so it counts even if updates aren't automatic.
    asked: bool,
    /// Open the new version after quitting.
    reopen: bool,
}

impl Global for Updates {}

impl Updates {
    pub fn ready(&self) -> Option<Version> {
        self.ready
    }

    pub fn offer(&self) -> Offer {
        match self.step {
            Step::Unable(_) => Offer::OpenReleases,
            _ if self.ready.is_some() => Offer::Restart,
            _ => Offer::Look,
        }
    }

    /// Where things are, and whether something went wrong.
    pub fn explain(&self, automatic: bool) -> (String, bool) {
        let text = match (&self.step, self.ready) {
            (Step::Unable(why), _) => why.clone(),
            (Step::Downloading(version), _) => format!("Downloading {version}"),
            (_, Some(version)) if automatic || self.asked => {
                format!("{version} is ready and takes over when you quit Rain")
            }
            (_, Some(version)) => format!("{version} is ready. Restart to use it"),
            (Step::Failed(why), _) => return (why.clone(), true),
            (Step::Looking, _) => "Looking for a new version".to_owned(),
            (Step::Newest, _) => "This is the newest version".to_owned(),
            (Step::Waiting, _) => "Not looked for a new version yet".to_owned(),
        };
        (text, false)
    }
}

/// Where Rain keeps what it downloads.
struct Folder(PathBuf);

impl Folder {
    fn of(cx: &App) -> Self {
        Self(cx.global::<Settings>().paths.cache.join("update"))
    }

    /// The version that is ready, if there is one.
    fn app(&self) -> PathBuf {
        self.0.join("Rain.app")
    }
}

/// Looks for updates now and then for as long as Rain runs.
pub fn start(cx: &mut App) {
    cx.set_global(Updates { step: Step::Waiting, ready: None, asked: false, reopen: false });
    if feed().is_none() {
        return;
    }
    let folder = Folder::of(cx);
    let automatic = is_automatic(cx);
    cx.spawn(async move |cx| {
        let found = cx.background_executor().spawn(async move {
            able(&folder)?;
            Ok::<_, anyhow::Error>(left_over(&folder, automatic))
        });
        let found = found.await;
        cx.update(|cx| {
            cx.update_global::<Updates, _>(|updates, _| match found {
                Ok(ready) => updates.ready = ready,
                Err(why) => updates.step = Step::Unable(why.to_string()),
            });
        });
        cx.background_executor().timer(FIRST).await;
        loop {
            if cx.update(|cx| is_automatic(cx)) {
                look(cx).await;
            }
            cx.background_executor().timer(EVERY).await;
        }
    })
    .detach();
}

fn is_automatic(cx: &App) -> bool {
    cx.global::<Settings>().config.updates.automatic
}

/// Where to look. Scripts that drive Rain look nowhere unless they say so.
fn feed() -> Option<String> {
    #[cfg(feature = "driver")]
    return match std::env::var("RAIN_UPDATES").ok()?.as_str() {
        "github" => Some(LATEST.to_owned()),
        feed => Some(feed.to_owned()),
    };
    #[cfg(not(feature = "driver"))]
    Some(LATEST.to_owned())
}

/// Looks right away, because the person wants to.
pub fn look_now(cx: &mut App) {
    cx.global_mut::<Updates>().asked = true;
    cx.spawn(async move |cx| look(cx).await).detach();
}

/// Quits, and opens the new version.
pub fn restart(cx: &mut App) {
    let updates = cx.global_mut::<Updates>();
    (updates.asked, updates.reopen) = (true, true);
    cx.quit();
}

/// Whether to open Rain again after quitting. Forgets it, for when quitting
/// needs an answer first and may not happen.
pub fn take_reopen(cx: &mut App) -> bool {
    std::mem::take(&mut cx.global_mut::<Updates>().reopen)
}

pub fn set_reopen(reopen: bool, cx: &mut App) {
    cx.global_mut::<Updates>().reopen = reopen;
}

/// Finds the newest release, and downloads it if it is newer than what is here.
async fn look(cx: &mut AsyncApp) {
    let have = cx.update(|cx| {
        let updates = cx.global::<Updates>();
        if matches!(updates.step, Step::Looking | Step::Downloading(_)) {
            return None;
        }
        let have = updates.ready.unwrap_or(Version::current()).max(Version::current());
        set(Step::Looking, cx);
        Some((have, Folder::of(cx)))
    });
    let (Some((have, folder)), Some(feed)) = (have, feed()) else { return };
    // This may have changed, for example because someone moved Rain.
    let (able, folder) = cx.background_executor().spawn(async move { (able(&folder), folder) }).await;
    if let Err(why) = able {
        return cx.update(|cx| set(Step::Unable(why.to_string()), cx));
    }
    let found = cx.background_executor().spawn(async move { latest(&feed) }).await;
    let release = match found {
        Ok(release) if release.version > have => release,
        Ok(_) => return cx.update(|cx| set(Step::Newest, cx)),
        Err(why) => return cx.update(|cx| fail(&why, cx)),
    };
    let version = release.version;
    cx.update(|cx| set(Step::Downloading(version), cx));
    let fetched = cx.background_executor().spawn(async move { fetch(&release, &folder) }).await;
    cx.update(|cx| match fetched {
        Ok(()) => cx.update_global::<Updates, _>(|updates, _| {
            (updates.step, updates.ready) = (Step::Newest, Some(version));
        }),
        Err(why) => fail(&why, cx),
    });
}

fn set(step: Step, cx: &mut App) {
    cx.update_global::<Updates, _>(|updates, _| updates.step = step);
}

fn fail(why: &anyhow::Error, cx: &mut App) {
    log::warn!("no update: {why:#}");
    // The first part is written for people.
    set(Step::Failed(why.to_string()), cx);
}

/// Puts the new version in place. Call when Rain is about to quit.
pub fn finish(cx: &mut App) {
    let updates = cx.global::<Updates>();
    let wanted = updates.ready.is_some() && !matches!(updates.step, Step::Unable(_));
    let wanted = wanted && (updates.asked || is_automatic(cx));
    let Some(app) = bundle() else { return };
    if wanted && let Err(why) = install(&Folder::of(cx).app(), &app) {
        log::error!("the update wasn't installed: {why:#}");
    }
    if updates.reopen {
        // Waits until this Rain is gone, or macOS would only bring it in front.
        let wait = "while kill -0 \"$0\" 2>/dev/null; do sleep 0.1; done; exec /usr/bin/open \"$1\"";
        let mut waiting = Command::new("/bin/sh");
        waiting.arg("-c").arg(wait).arg(std::process::id().to_string()).arg(&app);
        if let Err(why) = waiting.current_dir("/").stdin(Stdio::null()).spawn() {
            log::error!("Rain can't open again: {why}");
        }
    }
}

// ---- The work, which can take a while ----

#[derive(Debug, PartialEq)]
struct Release {
    version: Version,
    /// Where the zipped app is.
    url: String,
}

impl Release {
    /// Reads GitHub's description of a release.
    fn parse(text: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Described {
            tag_name: String,
            assets: Vec<Asset>,
        }
        #[derive(Deserialize)]
        struct Asset {
            name: String,
            browser_download_url: String,
        }
        let release: Described = serde_json::from_str(text).context("GitHub's answer makes no sense")?;
        let tag = release.tag_name;
        let version = Version::parse(&tag).with_context(|| format!("The release {tag} has no version"))?;
        let name = format!("Rain-{version}.zip");
        let asset = release.assets.into_iter().find(|asset| asset.name == name);
        let asset = asset.with_context(|| format!("The release {tag} has no {name}"))?;
        Ok(Self { version, url: asset.browser_download_url })
    }
}

fn latest(feed: &str) -> Result<Release> {
    let answer = curl(&["--max-time", "30", "-H", "Accept: application/vnd.github+json", feed]);
    Release::parse(&answer.context("GitHub can't be reached")?)
}

/// Downloads a release and checks it. Only then does it become the one that is
/// ready.
fn fetch(release: &Release, folder: &Folder) -> Result<()> {
    let version = release.version;
    fs::create_dir_all(&folder.0).context("There is no room for the download")?;
    // Next to where it belongs, so moving it there can't be half done.
    let work = folder.0.join(format!("new-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir(&work).context("There is no room for the download")?;
    let done = (|| {
        let (zip, unpacked) = (work.join("Rain.zip"), work.join("unpacked"));
        let limits = ["--max-time", "1800", "--max-filesize", LARGEST];
        curl(&[&limits[..], &["-o", text(&zip)?, &release.url]].concat())
            .with_context(|| format!("Rain {version} couldn't be downloaded"))?;
        run("/usr/bin/ditto", &["-x", "-k", text(&zip)?, text(&unpacked)?])
            .with_context(|| format!("The download of Rain {version} is broken"))?;
        let new = unpacked.join("Rain.app");
        check(&new, version)?;
        let _ = fs::remove_dir_all(folder.app());
        fs::rename(&new, folder.app()).context("There is no room for the download")
    })();
    let _ = fs::remove_dir_all(&work);
    done
}

/// Makes sure that a downloaded app is what it should be: from Rain's author,
/// the version it claims to be, and able to run on this Mac.
fn check(app: &Path, version: Version) -> Result<()> {
    signed_by_rain(app).with_context(|| format!("Rain {version} isn't signed by Rain's author"))?;
    // Otherwise an old version could pass for a new one.
    let found = version_of(app)?;
    ensure!(found == version, "The release {version} has Rain {found} in it");
    let needs = info(app, "LSMinimumSystemVersion")?;
    let macos = NSProcessInfo::processInfo().operatingSystemVersion();
    let macos = [macos.majorVersion, macos.minorVersion, macos.patchVersion].map(|part| part as u64);
    if Version::parse(&needs).is_some_and(|needs| needs > Version(macos[0], macos[1], macos[2])) {
        bail!("Rain {version} needs macOS {needs}");
    }
    Ok(())
}

fn signed_by_rain(app: &Path) -> Result<()> {
    let requirement = format!("-R={}", SIGNED_BY_RAIN.trim());
    run("/usr/bin/codesign", &["--verify", "--strict", &requirement, text(app)?]).map(drop)
}

fn version_of(app: &Path) -> Result<Version> {
    let version = info(app, "CFBundleShortVersionString")?;
    Version::parse(&version).with_context(|| format!("{} has no version", app.display()))
}

/// Something an app says about itself.
fn info(app: &Path, key: &str) -> Result<String> {
    let plist = app.join("Contents/Info.plist");
    let value = run("/usr/bin/plutil", &["-extract", key, "raw", "-o", "-", text(&plist)?])?;
    Ok(value.trim().to_owned())
}

/// Swaps the new version with the one in use, in a single step: there is an
/// app in place at any moment. The old one is deleted at the next start.
fn install(new: &Path, app: &Path) -> Result<()> {
    // Another Rain that was open too may already have done it, or someone put
    // a newer one there. Swapping would bring back the old one.
    let (from, to) = (version_of(app)?, version_of(new)?);
    ensure!(to > from, "{from} is there already, and {to} isn't newer");
    let paths = [new, app].map(|path| CString::new(path.as_os_str().as_bytes()));
    let [new, app] = paths;
    let (new, app) = (new?, app?);
    // SAFETY: both are valid strings that end in a zero.
    let failed = unsafe { libc::renamex_np(new.as_ptr(), app.as_ptr(), libc::RENAME_SWAP) } != 0;
    if failed {
        return Err(std::io::Error::last_os_error()).context("the apps can't be swapped");
    }
    Ok(())
}

/// The app that is running. There is none for a plain program.
fn bundle() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?.canonicalize().ok()?;
    // Rain.app/Contents/MacOS/rain
    let app = program.ancestors().nth(3)?;
    (app.extension()? == "app").then(|| app.to_owned())
}

/// Whether this copy of Rain can replace itself. If not, says why.
fn able(folder: &Folder) -> Result<()> {
    let app = bundle().context("Only the app updates itself, not one started from its code")?;
    // macOS runs a downloaded app from a hidden place until someone moves it.
    let moved = !app.components().any(|part| part.as_os_str() == "AppTranslocation");
    ensure!(moved, "Move Rain to your Applications folder, so it can update itself");
    // Someone's own build isn't Rain's to replace.
    ensure!(signed_by_rain(&app).is_ok(), "This copy of Rain is a build of its own, and stays as it is");
    let parent = app.parent().context("Rain is in no folder")?;
    for path in [parent, &app] {
        let name = CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: a valid string that ends in a zero.
        let writable = unsafe { libc::access(name.as_ptr(), libc::W_OK) } == 0;
        ensure!(writable, "You can't change {}, so Rain can't update itself", path.display());
    }
    fs::create_dir_all(&folder.0).context("Rain has no place for downloads")?;
    let same_disk = fs::metadata(&folder.0)?.dev() == fs::metadata(&app)?.dev();
    ensure!(same_disk, "Rain isn't on the same disk as your home folder, so it can't update itself");
    Ok(())
}

/// The version downloaded before the last quit, if it is still of use. Clears
/// away everything else, such as the version that Rain just replaced.
fn left_over(folder: &Folder, wanted: bool) -> Option<Version> {
    let app = folder.app();
    let ready = version_of(&app).ok().filter(|version| *version > Version::current());
    let ready = ready.filter(|version| wanted && check(&app, *version).is_ok());
    for entry in fs::read_dir(&folder.0).into_iter().flatten().flatten() {
        if ready.is_none() || entry.path() != app {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    ready
}

fn curl(arguments: &[&str]) -> Result<String> {
    // Without the person's own settings for curl, and only over HTTPS, also
    // when it is sent elsewhere.
    let protocols = if cfg!(feature = "driver") { "=https,http" } else { "=https" };
    let fixed = ["-q", "-fsSL", "--proto", protocols, "--proto-redir", protocols, "--connect-timeout", "15"];
    run("/usr/bin/curl", &[&fixed[..], arguments].concat())
}

fn run(program: &str, arguments: &[&str]) -> Result<String> {
    let output = Command::new(program).args(arguments).stdin(Stdio::null()).output()?;
    let errors = String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success(), "{program}: {} {}", output.status, errors.trim());
    Ok(String::from_utf8(output.stdout)?)
}

fn text(path: &Path) -> Result<&str> {
    path.to_str().with_context(|| format!("{} is an unusual path", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_their_numbers() {
        let version = |text| Version::parse(text).unwrap();
        assert!(version("v0.10.0") > version("0.9.12"));
        assert!(version("1.0.0") > version("0.99.99"));
        assert_eq!(version("v26.1"), Version(26, 1, 0));
        assert_eq!(version(" 0.2.0\n").to_string(), "0.2.0");
        for wrong in ["", "v", "1", "1.x", "1.2.3.4", "1.2.3-beta", "nightly"] {
            assert_eq!(Version::parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn finds_the_app_in_a_release() {
        let release = |tag: &str, name: &str| {
            format!(
                r#"{{"tag_name": "{tag}", "name": "x", "assets": [
                    {{"name": "notes.txt", "browser_download_url": "https://a/notes.txt"}},
                    {{"name": "{name}", "browser_download_url": "https://a/{name}", "size": 1}}]}}"#
            )
        };
        let found = Release::parse(&release("v0.2.0", "Rain-0.2.0.zip")).unwrap();
        assert_eq!(found, Release { version: Version(0, 2, 0), url: "https://a/Rain-0.2.0.zip".into() });
        let error = |text: &str| Release::parse(text).unwrap_err().to_string();
        assert_eq!(error(&release("v0.2.0", "Rain-0.1.0.zip")), "The release v0.2.0 has no Rain-0.2.0.zip");
        assert_eq!(error(&release("nightly", "Rain.zip")), "The release nightly has no version");
        assert_eq!(error("<html>"), "GitHub's answer makes no sense");
    }

    /// An app with nothing but a version.
    fn app(path: &Path, version: &str) {
        fs::create_dir_all(path.join("Contents")).unwrap();
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
            <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"#
        );
        fs::write(path.join("Contents/Info.plist"), plist).unwrap();
    }

    #[test]
    fn a_new_version_swaps_places_with_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let (new, old) = (dir.path().join("new.app"), dir.path().join("é old.app"));
        app(&new, "0.10.0");
        app(&old, "0.9.0");
        install(&new, &old).unwrap();
        assert_eq!(version_of(&old).unwrap(), Version(0, 10, 0));
        assert_eq!(version_of(&new).unwrap(), Version(0, 9, 0));
        // Doing it twice would undo it.
        assert!(install(&new, &old).is_err());
        assert_eq!(version_of(&old).unwrap(), Version(0, 10, 0));
        assert!(install(&dir.path().join("none.app"), &old).is_err());
    }

    #[test]
    fn only_what_rains_author_signed_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("Rain.app");
        app(&fake, "9.0.0");
        let error = check(&fake, Version(9, 0, 0)).unwrap_err().to_string();
        assert_eq!(error, "Rain 9.0.0 isn't signed by Rain's author");
        // Signed, but by someone else.
        assert!(signed_by_rain(Path::new("/System/Applications/Calculator.app")).is_err());
    }

    #[test]
    fn leftovers_are_cleared_away() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder(dir.path().join("update"));
        app(&folder.app(), "0.0.1");
        fs::create_dir(folder.0.join("new-123")).unwrap();
        assert_eq!(left_over(&folder, true), None);
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 0);
    }

    #[test]
    fn says_where_things_are() {
        let updates = |step, ready, asked| Updates { step, ready, asked, reopen: false }.explain(false);
        let new = Some(Version(0, 2, 0));
        assert_eq!(updates(Step::Newest, None, false).0, "This is the newest version");
        assert_eq!(updates(Step::Newest, new, false).0, "0.2.0 is ready. Restart to use it");
        assert_eq!(updates(Step::Looking, new, true).0, "0.2.0 is ready and takes over when you quit Rain");
        assert_eq!(updates(Step::Failed("No".into()), None, false), ("No".into(), true));
    }
}
