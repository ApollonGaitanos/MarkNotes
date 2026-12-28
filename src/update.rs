//! Local AppImages and signed GitHub updates share the same installer.
pub mod github;

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const APP: &str = "markdown-notes";
const MAX_PACKAGE: u64 = 300 * 1024 * 1024;
const MAX_MANIFEST: u64 = 64 * 1024;
/// Part of what every version says to `--help`.
const ANSWER_START: &str = "markdown-notes [";
/// How long a package may take to answer that.
const ANSWER: Duration = Duration::from_secs(20);
/// Set by the AppImage runtime for the program inside.
const RUNTIME_VARS: [&str; 4] = ["APPIMAGE", "APPDIR", "ARGV0", "OWD"];

type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Self(0, 0, 0))
    }

    /// Exactly three plain numbers.
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|p| {
            let plain = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            p.parse().ok().filter(|_| plain)
        });
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    app: String,
    version: String,
    #[serde(default)]
    commit: String,
    /// Name of the package, in the same folder.
    file: String,
    size: u64,
    sha256: String,
}

/// A package that is what its manifest says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub commit: String,
    pub package: PathBuf,
    pub size: u64,
    pub sha256: String,
    pub download: Option<std::sync::Arc<github::Download>>,
}

fn name_of(path: &Path) -> String {
    crate::app::name_of(path)
}

fn beside(path: &Path, more: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(more);
    path.with_file_name(name)
}

/// Refuse what somebody else could change behind the user's back.
fn check_owner(path: &Path, meta: &fs::Metadata) -> Result<()> {
    let me = rustix::process::getuid().as_raw();
    if (meta.uid() != me && meta.uid() != 0) || meta.mode() & 0o022 != 0 {
        return Err(format!(
            "“{}” can be changed by other users, so it is not used.",
            path.display()
        ));
    }
    Ok(())
}

/// Open an ordinary file that only the user can change, never through a link.
fn open_own(path: &Path) -> Result<(File, fs::Metadata)> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let fail = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => format!("“{}” does not exist.", name_of(path)),
        _ if e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => {
            format!("“{}” is a link. Choose the file itself.", name_of(path))
        }
        _ => format!("“{}” cannot be read: {e}", name_of(path)),
    };
    let file = File::options()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)
        .map_err(fail)?;
    let meta = file.metadata().map_err(fail)?;
    if !meta.is_file() {
        return Err(format!("“{}” is not a file.", name_of(path)));
    }
    check_owner(path, &meta)?;
    Ok((file, meta))
}

/// The real path of a folder that only the user can change.
fn own_folder(path: &Path) -> Result<PathBuf> {
    let fail = |e: io::Error| format!("The folder “{}” cannot be used: {e}", path.display());
    let folder = fs::canonicalize(path).map_err(fail)?;
    let meta = fs::metadata(&folder).map_err(fail)?;
    if !meta.is_dir() {
        return Err(format!("“{}” is not a folder.", path.display()));
    }
    check_owner(&folder, &meta)?;
    Ok(folder)
}

/// Copy `from` to `to` and return the size and SHA-256 of what was copied.
fn copy_hashed(from: &mut File, to: &mut impl Write) -> io::Result<(u64, String)> {
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut buffer = vec![0; 256 * 1024];
    let mut from = from.take(MAX_PACKAGE + 1);
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        to.write_all(&buffer[..n])?;
        size += n as u64;
    }
    let hash = hash.finalize();
    Ok((size, hash.iter().map(|b| format!("{b:02x}")).collect()))
}

impl Release {
    /// Read what `manifest` says, without looking at the package.
    fn read(manifest: &Path) -> Result<Self> {
        let bad = |why: &str| format!("“{}” cannot be used: {why}.", name_of(manifest));
        let (file, meta) = open_own(manifest)?;
        if meta.len() > MAX_MANIFEST {
            return Err(bad("it is too large"));
        }
        let m: Manifest = serde_json::from_reader(io::BufReader::new(file.take(MAX_MANIFEST)))
            .map_err(|e| bad(&e.to_string()))?;
        if m.app != APP {
            return Err(bad("it belongs to another app"));
        }
        let version = Version::parse(&m.version).ok_or_else(|| bad("the version is not valid"))?;
        let hex = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
        if m.sha256.len() != 64 || !m.sha256.bytes().all(hex) {
            return Err(bad("the checksum is not valid"));
        }
        if m.size == 0 || m.size > MAX_PACKAGE {
            return Err(bad("the size is not valid"));
        }
        // Also keeps the package in the same folder.
        if manifest.file_name() != Some(format!("{}.json", m.file).as_ref()) {
            return Err(bad("it names a different file"));
        }
        Ok(Self {
            version,
            commit: m.commit.chars().filter(char::is_ascii_hexdigit).collect(),
            package: manifest.with_file_name(m.file),
            size: m.size,
            sha256: m.sha256,
            download: None,
        })
    }

    /// The package at `path`, checked against the manifest beside it.
    fn of(path: &Path) -> Result<Self> {
        let folder = own_folder(path.parent().unwrap_or(Path::new("/")))?;
        let path = folder.join(path.file_name().unwrap_or_default());
        let manifest = beside(&path, ".json");
        if fs::symlink_metadata(&manifest).is_err() {
            return Err(format!(
                "“{}” has no “{}” beside it, so nothing tells whether it is genuine. \
                 It was not used.",
                name_of(&path),
                name_of(&manifest)
            ));
        }
        let release = Self::read(&manifest)?;
        release.copy(&mut io::sink())?;
        Ok(release)
    }

    /// Copy the package, failing unless every byte is as expected.
    fn copy(&self, to: &mut impl Write) -> Result<()> {
        let name = name_of(&self.package);
        let (mut file, meta) = open_own(&self.package)?;
        let wrong = || {
            format!(
                "“{name}” is not the file that was built: its checksum differs. It was not used."
            )
        };
        if meta.len() != self.size {
            return Err(wrong());
        }
        let mut head = [0; 11];
        let read = file.read_exact(&mut head);
        if read.is_err() || &head[..4] != b"\x7fELF" || &head[8..] != b"AI\x02" {
            return Err(format!("“{name}” is not an AppImage."));
        }
        io::Seek::rewind(&mut file).map_err(|e| e.to_string())?;
        let copied = copy_hashed(&mut file, to).map_err(|e| format!("Copying failed: {e}"))?;
        if copied != (self.size, self.sha256.clone()) {
            return Err(wrong());
        }
        Ok(())
    }

    fn write_manifest(&self) -> Result<()> {
        let manifest = Manifest {
            app: APP.to_owned(),
            version: self.version.to_string(),
            commit: self.commit.clone(),
            file: name_of(&self.package),
            size: self.size,
            sha256: self.sha256.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
        crate::store::write_private(&beside(&self.package, ".json"), &bytes)
            .map_err(|e| format!("The backup could not be described: {e}"))
    }
}

/// What the user has to know before agreeing.
pub const TRUST: &str = "The checksum shows that the file is undamaged, not who made it. \
                         Install only what you built or trust. It is started once as a test, \
                         with your permissions, before it takes the place of the present version.";

/// The newest package in `folder` that is newer than `current`.
pub fn find(folder: &Path, current: Version) -> Result<Option<Release>> {
    let folder = own_folder(folder)?;
    let mut newest: Option<Release> = None;
    let mut problem = None;
    for entry in fs::read_dir(&folder).map_err(|e| e.to_string())?.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if !name.ends_with(".appimage.json") {
            continue;
        }
        match Release::read(&entry.path()) {
            Ok(r) => {
                let best = newest.as_ref().map_or(current, |n| n.version);
                if r.version > best {
                    newest = Some(r);
                }
            }
            Err(e) => problem = Some(e),
        }
    }
    match (newest, problem) {
        (Some(release), _) => Release::of(&release.package).map(Some),
        (None, Some(problem)) => Err(problem),
        (None, None) => Ok(None),
    }
}

/// A package that the user picked. It too must be newer.
pub fn picked(path: &Path, current: Version) -> Result<Release> {
    let release = Release::of(path)?;
    if release.version <= current {
        return Err(format!(
            "“{}” is version {}, which is not newer than {current}.",
            name_of(path),
            release.version
        ));
    }
    Ok(release)
}

/// What there is to go back to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    pub good: Option<Release>,
    /// Names of files that cannot be used: newer than that one, or of a
    /// version that cannot be read.
    pub damaged: Vec<String>,
}

impl Kept {
    /// Why it is not the newest one that is offered.
    pub fn warning(&self) -> Option<String> {
        let names = self.damaged.join(", ");
        (!names.is_empty()).then(|| format!("Kept, but damaged and not offered: {names}."))
    }
}

/// What tells whether a file is still the same one.
type Identity = (u64, u64, u64, i64, i64);

fn identity(meta: &fs::Metadata) -> Identity {
    (
        meta.dev(),
        meta.ino(),
        meta.size(),
        meta.mtime(),
        meta.mtime_nsec(),
    )
}

/// The AppImage that this program was started from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub path: PathBuf,
    id: Identity,
}

impl Installed {
    pub fn detect() -> Result<Self> {
        if rustix::process::geteuid().is_root() {
            return Err("Updates are not available to the administrator (root).".to_owned());
        }
        let var = |name| std::env::var_os(name).map(PathBuf::from);
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        Self::from(var("APPIMAGE"), var("APPDIR"), &exe)
    }

    /// Another AppImage, such as a terminal, passes its variables on to what
    /// is started from it. They are ours only if we run from inside it.
    fn from(package: Option<PathBuf>, mount: Option<PathBuf>, exe: &Path) -> Result<Self> {
        let none = || "This copy does not run from an AppImage, so it cannot be updated.".into();
        let (Some(path), Some(mount)) = (package, mount) else {
            return Err(none());
        };
        let mount = fs::canonicalize(mount).map_err(|_| none())?;
        if mount == Path::new("/") || !exe.starts_with(mount) {
            return Err(none());
        }
        let (_, meta) = open_own(&path)?;
        if fs::canonicalize(&path).ok().as_ref() != Some(&path) {
            return Err(format!("“{}” is reached through a link.", path.display()));
        }
        Ok(Self {
            path,
            id: identity(&meta),
        })
    }

    fn check_same(&self) -> Result<()> {
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if identity(&meta) == self.id => Ok(()),
            _ => Err(format!(
                "“{}” was replaced since the app started. Restart the app first.",
                name_of(&self.path)
            )),
        }
    }

    /// The older versions beside the app, newest first, up to the first one
    /// that is still what it was when it was kept.
    pub fn kept(&self, current: Version) -> Kept {
        let mut kept = Kept::default();
        let mut found = Vec::new();
        for manifest in self.manifests() {
            // Without the package there is nothing to go back to.
            let package = manifest.with_extension("");
            if !fs::symlink_metadata(&package).is_ok_and(|m| !m.is_dir()) {
                continue;
            }
            match Release::read(&manifest) {
                Ok(release) if release.version < current => found.push(release),
                Ok(_) => {}
                // Its version is not known, but its name is.
                Err(_) => kept.damaged.push(name_of(&package)),
            }
        }
        found.sort_by_key(|r| std::cmp::Reverse(r.version));
        for release in found {
            if let Ok(good) = Release::of(&release.package) {
                kept.good = Some(good);
                break;
            }
            kept.damaged.push(name_of(&release.package));
        }
        kept.damaged.sort();
        kept
    }

    fn manifests(&self) -> Vec<PathBuf> {
        let prefix = format!("{}.v", name_of(&self.path));
        let folder = self.path.parent().and_then(|f| fs::read_dir(f).ok());
        let entries = folder.into_iter().flatten().flatten();
        let ours = entries.filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with(&prefix) && name.ends_with(".bak.json")
        });
        ours.map(|e| e.path()).collect()
    }

    /// Put `release` in the place of the running AppImage. Until the last step
    /// nothing changes, and the present file is kept beside it. Returns where.
    pub fn replace(&self, release: &Release, current: Version) -> Result<PathBuf> {
        self.replace_with(release, current, answers)
    }

    fn replace_with(
        &self,
        release: &Release,
        current: Version,
        test: impl Fn(&Path) -> Result<()>,
    ) -> Result<PathBuf> {
        self.check_same()?;
        let folder = own_folder(self.path.parent().unwrap_or(Path::new("/")))?;
        let (mut old, meta) = open_own(&self.path)?;
        let fail = |e: io::Error| format!("Nothing was changed: {e}");

        let mut new = tempfile::Builder::new()
            .prefix(".markdown-notes-update-")
            .tempfile_in(&folder)
            .map_err(fail)?;
        release.copy(&mut new)?;
        let mode = meta.permissions().mode() & 0o755 | 0o700;
        new.as_file()
            .set_permissions(fs::Permissions::from_mode(mode))
            .map_err(fail)?;
        new.as_file().sync_all().map_err(fail)?;
        // Closed, as a file that is open for writing cannot be started.
        let new = new.into_temp_path();
        test(&new)?;
        // Nothing may have touched it since it was checked.
        let (mut again, meta) = open_own(&new)?;
        let now = copy_hashed(&mut again, &mut io::sink()).map_err(fail)?;
        let same_mode = meta.mode() & 0o7777 == mode;
        if !same_mode || now != (release.size, release.sha256.clone()) {
            return Err("Nothing was changed: the copy was altered.".to_owned());
        }
        drop(again);

        let (size, sha256) = copy_hashed(&mut old, &mut io::sink()).map_err(fail)?;
        let backup = self.keep(current, size, sha256)?;
        self.check_same()?;
        swap(&new, &self.path).map_err(fail)?;
        // If the file was replaced just now, that one is wanted, not ours.
        if let Ok(meta) = fs::symlink_metadata(&new)
            && identity(&meta).1 != self.id.1
        {
            swap(&new, &self.path).map_err(|e| format!("“{}”: {e}", self.path.display()))?;
            return self.check_same().map(|()| backup);
        }
        if let Ok(folder) = File::open(&folder) {
            let _ = folder.sync_all();
        }
        Ok(backup)
    }

    /// Keep the present AppImage under another name, without ever replacing
    /// a file that is there.
    fn keep(&self, version: Version, size: u64, sha256: String) -> Result<PathBuf> {
        for n in 1..100 {
            let more = if n == 1 {
                String::new()
            } else {
                format!("-{n}")
            };
            let backup = beside(&self.path, &format!(".v{version}{more}.bak"));
            let release = Release {
                version,
                commit: commit().to_owned(),
                package: backup.clone(),
                download: None,
                size,
                sha256: sha256.clone(),
            };
            let manifest = beside(&backup, ".json");
            if fs::symlink_metadata(&backup).is_ok() || fs::symlink_metadata(&manifest).is_ok() {
                // The same version may have been kept before.
                if Release::of(&backup).is_ok_and(|r| r.sha256 == sha256) {
                    return Ok(backup);
                }
                continue;
            }
            let kept = fs::hard_link(&self.path, &backup).or_else(|_| {
                let mut from = File::open(&self.path)?;
                let mut to = File::options()
                    .write(true)
                    .create_new(true)
                    .mode(0o755)
                    .open(&backup)?;
                io::copy(&mut from, &mut to)?;
                to.sync_all()
            });
            kept.map_err(|e| format!("Nothing was changed, as no backup could be made: {e}"))?;
            // Read back, so that going back is known to work.
            let good = self
                .check_same()
                .and_then(|()| release.write_manifest())
                .and_then(|()| Release::of(&backup));
            if let Err(why) = good {
                // Both were made just now.
                let _ = fs::remove_file(&backup);
                let _ = fs::remove_file(&manifest);
                return Err(why);
            }
            return Ok(backup);
        }
        Err("Nothing was changed: there are too many backups.".to_owned())
    }
}

/// Exchange two files in one step, so that there is always one at `path`.
fn swap(new: &Path, path: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;
    match renameat_with(CWD, new, CWD, path, RenameFlags::EXCHANGE) {
        Ok(()) => Ok(()),
        // Not every file system can. This one is atomic too.
        Err(Errno::INVAL | Errno::NOSYS) => fs::rename(new, path),
        Err(e) => Err(e.into()),
    }
}

/// A command for a package that does not take us for its own runtime.
fn start(package: &Path) -> Command {
    let mut command = Command::new(package);
    for name in RUNTIME_VARS {
        command.env_remove(name);
    }
    command
}

/// Whether the package runs on this system at all. Every version answers
/// `--help` without opening a window. This is the first time that anything in
/// the package runs: the user has agreed to it, and its bytes were checked.
fn answers(package: &Path) -> Result<()> {
    let fail =
        |why: String| format!("The new version does not start, so nothing was changed: {why}");
    let begin = Instant::now();
    let mut child = loop {
        let child = start(package)
            .arg("--help")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        match child {
            // Something started elsewhere in the app can hold it for a moment.
            Err(e)
                if e.kind() == io::ErrorKind::ExecutableFileBusy
                    && begin.elapsed() < Duration::from_secs(2) =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            child => break child.map_err(|e| fail(e.to_string()))?,
        }
    };
    while child.try_wait().map_err(|e| fail(e.to_string()))?.is_none() {
        if begin.elapsed() > ANSWER {
            let _ = child.kill();
            let _ = child.wait();
            return Err(fail("it did not answer".to_owned()));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().map_err(|e| fail(e.to_string()))?;
    if output.status.success() && String::from_utf8_lossy(&output.stdout).contains(ANSWER_START) {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(fail(said.lines().next().unwrap_or("no answer").to_owned()))
}

/// The commit this program was built from, if the build said so.
pub fn commit() -> &'static str {
    option_env!("MARKDOWN_NOTES_COMMIT").unwrap_or("")
}

/// The AppImage to start once the app has closed and stored everything.
static NEXT: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn start_after_exit(package: PathBuf) {
    if let Ok(mut next) = NEXT.lock() {
        *next = Some(package);
    }
}

pub fn take_next() -> Option<PathBuf> {
    NEXT.lock().ok()?.take()
}

/// Become the new version, if one was installed and the user wants it now.
/// Returns only if that did not happen.
pub fn start_next() {
    use std::os::unix::process::CommandExt;
    let Some(package) = take_next() else {
        return;
    };
    let error = start(&package).exec();
    eprintln!("{} did not start: {error}", package.display());
}

/// `--check-update FOLDER`, `--update FOLDER` and `--rollback`, for use without
/// a window. Asks before it changes anything.
pub fn command(args: &[String]) -> Option<Result<()>> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let current = Version::current();
    Some(match args[..] {
        ["--version"] => {
            println!("{APP} {current} {}", commit());
            Ok(())
        }
        ["--check-update", folder] => find(Path::new(folder), current).map(|found| match found {
            Some(release) => describe(&release),
            None => println!("Nothing newer than {current}."),
        }),
        ["--update", folder] => (|| {
            let installed = Installed::detect()?;
            match find(Path::new(folder), current)? {
                Some(release) => ask_and_replace(&installed, &release, current),
                None => {
                    println!("Nothing newer than {current}.");
                    Ok(())
                }
            }
        })(),
        ["--rollback"] => (|| {
            let installed = Installed::detect()?;
            let kept = installed.kept(current);
            if let Some(warning) = kept.warning() {
                println!("{warning}");
            }
            let release = kept
                .good
                .ok_or("There is no older version to go back to.")?;
            ask_and_replace(&installed, &release, current)
        })(),
        _ => return None,
    })
}

fn describe(release: &Release) {
    println!("Version  {}", release.version);
    println!("Commit   {}", release.commit);
    println!("File     {}", release.package.display());
    println!("SHA-256  {}", release.sha256);
}

fn ask_and_replace(installed: &Installed, release: &Release, current: Version) -> Result<()> {
    describe(release);
    println!("Replaces {} (version {current})", installed.path.display());
    println!("{TRUST}");
    print!("Type yes to replace it: ");
    let _ = io::stdout().flush();
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    if answer.trim() != "yes" {
        println!("Nothing was changed.");
        return Ok(());
    }
    let backup = installed.replace(release, current)?;
    println!("Version {} is installed.", release.version);
    println!("Version {current} is kept in {}", backup.display());
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const NOW: Version = Version(0, 3, 0);

    /// A folder with an "installed" AppImage and one with releases.
    pub struct Lab {
        pub dir: tempfile::TempDir,
    }

    fn package(text: &str) -> Vec<u8> {
        let mut bytes = b"\x7fELF\x02\x01\x01\0AI\x02".to_vec();
        bytes.extend(text.as_bytes());
        bytes
    }

    fn sha(bytes: &[u8]) -> String {
        let hash = Sha256::digest(bytes);
        hash.iter().map(|b| format!("{b:02x}")).collect()
    }

    impl Lab {
        pub fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let lab = Self { dir };
            for name in ["apps", "dist", "mount"] {
                fs::create_dir(lab.path(name)).unwrap();
                lab.mode(name, 0o755);
            }
            fs::write(lab.path("apps/notes.appimage"), package("old")).unwrap();
            lab.mode("apps/notes.appimage", 0o755);
            lab
        }

        pub fn path(&self, name: &str) -> PathBuf {
            fs::canonicalize(self.dir.path()).unwrap().join(name)
        }

        fn mode(&self, name: &str, mode: u32) {
            fs::set_permissions(self.path(name), fs::Permissions::from_mode(mode)).unwrap();
        }

        pub fn installed(&self) -> Installed {
            let mount = self.path("mount");
            let exe = mount.join("usr/bin/markdown-notes");
            Installed::from(Some(self.path("apps/notes.appimage")), Some(mount), &exe).unwrap()
        }

        /// Put a release in `dist` and return its path.
        pub fn release(&self, version: &str) -> PathBuf {
            let bytes = package(&format!("new {version}"));
            let file = format!("N-{version}.AppImage");
            self.manifest(&file, version, &bytes, &file);
            let path = self.path("dist").join(&file);
            fs::write(&path, bytes).unwrap();
            self.mode(&format!("dist/{file}"), 0o644);
            path
        }

        fn manifest(&self, beside: &str, version: &str, bytes: &[u8], file: &str) {
            let name = format!("dist/{beside}.json");
            let text = serde_json::json!({
                "app": APP, "version": version, "commit": "abc123",
                "file": file, "size": bytes.len(), "sha256": sha(bytes),
            });
            fs::write(self.path(&name), text.to_string()).unwrap();
            self.mode(&name, 0o644);
        }

        /// An older version beside the installed one.
        pub fn keep_old(&self, version: &str) {
            let name = format!("notes.appimage.v{version}.bak");
            self.manifest("old", version, &package("older"), &name);
            let backup = self.path("apps").join(&name);
            fs::rename(self.path("dist/old.json"), beside(&backup, ".json")).unwrap();
            fs::write(backup, package("older")).unwrap();
            self.mode(&format!("apps/{name}"), 0o755);
        }

        pub fn files(&self) -> Vec<String> {
            let entries = fs::read_dir(self.path("apps")).unwrap().flatten();
            let mut names: Vec<_> = entries.map(|e| name_of(&e.path())).collect();
            names.sort();
            names
        }

        fn read(&self, name: &str) -> Vec<u8> {
            fs::read(self.path(name)).unwrap()
        }
    }

    /// For tests of the interface, whose packages are not real programs.
    pub fn replace(app: &Installed, release: &Release, now: Version) -> Result<PathBuf> {
        app.replace_with(release, now, fine)
    }

    #[test]
    fn nothing_runs_before_its_bytes_are_checked() {
        let lab = Lab::new();
        let path = lab.release("0.4.0");
        let release = picked(&path, NOW).unwrap();
        let runs = std::cell::Cell::new(0);
        let installed = lab.installed();
        let count = |copy: &Path| {
            runs.set(runs.get() + 1);
            // A copy with the right bytes, while the present file still stands.
            assert_ne!(copy, path);
            assert_eq!(sha(&fs::read(copy).unwrap()), release.sha256);
            assert_eq!(lab.read("apps/notes.appimage"), package("old"));
            Ok(())
        };
        // Same size, other bytes: replaced after the user has seen it.
        fs::write(&path, package("bad 0.4.0")).unwrap();
        assert!(installed.replace_with(&release, NOW, count).is_err());
        assert_eq!(runs.get(), 0);
        lab.release("0.4.0");
        // A copy that is altered while it is tested is not installed.
        let alter = |copy: &Path| {
            fs::write(copy, package("bad 0.4.0")).unwrap();
            Ok(())
        };
        let altered = installed.replace_with(&release, NOW, alter).unwrap_err();
        assert!(altered.contains("altered"));
        assert_eq!(lab.files(), ["notes.appimage"]);
        // Nor one that can no longer be started, or that others can change.
        for mode in [0o600, 0o777, 0o4755] {
            let change = |copy: &Path| {
                fs::set_permissions(copy, fs::Permissions::from_mode(mode)).unwrap();
                Ok(())
            };
            assert!(installed.replace_with(&release, NOW, change).is_err());
            assert_eq!(lab.files(), ["notes.appimage"]);
            assert_eq!(lab.read("apps/notes.appimage"), package("old"));
        }
        installed.replace_with(&release, NOW, count).unwrap();
        assert_eq!(runs.get(), 1);
        // Going back is checked in the same way.
        let new = Version(0, 4, 0);
        let old = lab.installed().kept(new).good.unwrap();
        fs::write(&old.package, package("odd")).unwrap();
        let back = lab.installed().replace_with(&old, new, |_| panic!("ran"));
        assert!(back.is_err());
        assert_eq!(lab.read("apps/notes.appimage"), package("new 0.4.0"));
    }

    fn fine(_: &Path) -> Result<()> {
        Ok(())
    }

    #[test]
    fn versions_are_compared_as_numbers() {
        let v = |t| Version::parse(t).unwrap();
        assert!(v("0.10.0") > v("0.9.9") && v("1.0.0") > v("0.99.99"));
        assert_eq!(v("0.3.0").to_string(), "0.3.0");
        for bad in [
            "", "1", "1.2", "1.2.3.4", "1.2.x", "+1.2.3", "1.2.3-rc", "1..3", " 1.2.3",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
        assert_ne!(Version::current(), Version(0, 0, 0));
    }

    #[test]
    fn only_the_newest_newer_package_is_offered() {
        let lab = Lab::new();
        let dist = lab.path("dist");
        assert_eq!(find(&dist, NOW), Ok(None));
        lab.release("0.2.1");
        lab.release("0.3.0");
        assert_eq!(find(&dist, NOW), Ok(None));
        lab.release("0.9.0");
        let newest = lab.release("0.10.0");
        // A package without a manifest is not even looked at.
        fs::write(dist.join("N-9.9.9.AppImage"), package("x")).unwrap();
        let found = find(&dist, NOW).unwrap().unwrap();
        assert_eq!((found.version, found.package), (Version(0, 10, 0), newest));
        assert_eq!(found.commit, "abc123");
        assert!(find(&lab.path("nowhere"), NOW).is_err());
        assert!(find(&lab.path("apps/notes.appimage"), NOW).is_err());
    }

    #[test]
    fn a_picked_package_must_be_newer_and_described() {
        let lab = Lab::new();
        let new = lab.release("0.4.0");
        assert_eq!(picked(&new, NOW).unwrap().version, Version(0, 4, 0));
        for same in [lab.release("0.3.0"), lab.release("0.1.0")] {
            assert!(picked(&same, NOW).unwrap_err().contains("not newer"));
        }
        fs::remove_file(beside(&new, ".json")).unwrap();
        assert!(picked(&new, NOW).unwrap_err().contains("genuine"));
    }

    #[test]
    fn anything_suspicious_is_refused() {
        type Spoil = fn(&Lab, &Path);
        let cases: [(&str, Spoil); 13] = [
            ("changed bytes", |_, p| {
                let mut bytes = fs::read(p).unwrap();
                *bytes.last_mut().unwrap() ^= 1;
                fs::write(p, bytes).unwrap();
            }),
            ("longer", |_, p| {
                let mut bytes = fs::read(p).unwrap();
                bytes.push(0);
                fs::write(p, bytes).unwrap();
            }),
            ("missing package", |_, p| fs::remove_file(p).unwrap()),
            ("package is a link", |l, p| {
                fs::rename(p, l.path("dist/real")).unwrap();
                std::os::unix::fs::symlink(l.path("dist/real"), p).unwrap();
            }),
            ("manifest is a link", |l, p| {
                let m = beside(p, ".json");
                fs::rename(&m, l.path("dist/real")).unwrap();
                std::os::unix::fs::symlink(l.path("dist/real"), m).unwrap();
            }),
            ("others can write it", |l, _| {
                l.mode("dist/N-0.4.0.AppImage", 0o666);
            }),
            ("others can write the manifest", |l, _| {
                l.mode("dist/N-0.4.0.AppImage.json", 0o664);
            }),
            ("others can write the folder", |l, _| l.mode("dist", 0o777)),
            ("no AppImage", |l, p| {
                l.manifest(
                    "N-0.4.0.AppImage",
                    "0.4.0",
                    b"#!/bin/sh\nevil",
                    "N-0.4.0.AppImage",
                );
                fs::write(p, b"#!/bin/sh\nevil").unwrap();
            }),
            ("another folder", |l, _| {
                l.manifest("N-0.4.0.AppImage", "0.4.0", b"x", "../apps/notes.appimage");
            }),
            ("another name", |l, _| {
                l.manifest("N-0.4.0.AppImage", "0.4.0", b"x", "other.AppImage");
            }),
            ("odd version", |l, _| {
                l.manifest("N-0.4.0.AppImage", "0.4", b"x", "N-0.4.0.AppImage");
            }),
            ("another app", |l, _| {
                let m = l.path("dist/N-0.4.0.AppImage.json");
                let text = fs::read_to_string(&m).unwrap();
                fs::write(m, text.replace(APP, "editor")).unwrap();
            }),
        ];
        for (what, spoil) in cases {
            let lab = Lab::new();
            let path = lab.release("0.4.0");
            assert!(picked(&path, NOW).is_ok());
            spoil(&lab, &path);
            assert!(picked(&path, NOW).is_err(), "{what}");
            assert!(find(&lab.path("dist"), NOW).is_err(), "{what}");
        }
    }

    #[test]
    fn a_package_is_replaced_and_brought_back() {
        let lab = Lab::new();
        let release = picked(&lab.release("0.4.0"), NOW).unwrap();
        let app = lab.installed();
        assert_eq!(app.kept(NOW), Kept::default());
        // Another tool's backup is not ours to touch.
        fs::write(lab.path("apps/notes.appimage.bak"), "theirs").unwrap();
        let backup = app.replace_with(&release, NOW, fine).unwrap();
        assert_eq!(backup, lab.path("apps/notes.appimage.v0.3.0.bak"));
        assert_eq!(lab.read("apps/notes.appimage"), package("new 0.4.0"));
        assert_eq!(fs::read(&backup).unwrap(), package("old"));
        assert_eq!(lab.read("apps/notes.appimage.bak"), b"theirs");
        let mode = fs::metadata(lab.path("apps/notes.appimage"))
            .unwrap()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
        assert_eq!(lab.files().len(), 4, "{:?}", lab.files());

        // The app that is still running no longer matches the file.
        let again = app.replace_with(&release, NOW, fine).unwrap_err();
        assert!(again.contains("Restart"), "{again}");

        // The new version goes back, and is itself kept.
        let app = lab.installed();
        let new = Version(0, 4, 0);
        let old = app.kept(new).good.unwrap();
        assert_eq!(old.version, NOW);
        app.replace_with(&old, new, fine).unwrap();
        assert_eq!(lab.read("apps/notes.appimage"), package("old"));
        assert_eq!(
            lab.read("apps/notes.appimage.v0.4.0.bak"),
            package("new 0.4.0")
        );
        // And forward again, with the backup that is there already.
        let app = lab.installed();
        app.replace_with(&release, NOW, fine).unwrap();
        assert_eq!(lab.read("apps/notes.appimage"), package("new 0.4.0"));
        assert_eq!(lab.files().len(), 6, "{:?}", lab.files());
    }

    #[test]
    fn a_failure_changes_nothing() {
        let lab = Lab::new();
        let path = lab.release("0.4.0");
        let release = picked(&path, NOW).unwrap();
        let app = lab.installed();
        let same = |lab: &Lab| {
            assert_eq!(lab.read("apps/notes.appimage"), package("old"));
            assert_eq!(lab.files(), ["notes.appimage"]);
        };
        // It does not start here.
        let r = app.replace_with(&release, NOW, |_| Err("no".into()));
        assert_eq!(r, Err("no".into()));
        same(&lab);
        // Not a program at all, so the real test fails too.
        assert!(app.replace(&release, NOW).is_err());
        same(&lab);
        // Changed after it was offered.
        fs::write(&path, package("new 0.4.1")).unwrap();
        assert!(app.replace_with(&release, NOW, fine).is_err());
        same(&lab);
        // Others can write where the app is.
        let path = lab.release("0.4.0");
        let release = picked(&path, NOW).unwrap();
        lab.mode("apps", 0o777);
        assert!(app.replace_with(&release, NOW, fine).is_err());
        lab.mode("apps", 0o755);
        same(&lab);
        // Replaced by another tool while the app runs, also at the last moment.
        let other = || {
            fs::write(lab.path("apps/tmp"), package("other")).unwrap();
            fs::rename(lab.path("apps/tmp"), lab.path("apps/notes.appimage")).unwrap();
        };
        let r = app.replace_with(&release, NOW, |_| {
            other();
            Ok(())
        });
        assert!(r.unwrap_err().contains("Restart"));
        assert_eq!(lab.read("apps/notes.appimage"), package("other"));
        assert_eq!(lab.files(), ["notes.appimage"]);
    }

    #[test]
    fn another_backup_with_the_same_name_is_left_alone() {
        let lab = Lab::new();
        let release = picked(&lab.release("0.4.0"), NOW).unwrap();
        fs::write(lab.path("apps/notes.appimage.v0.3.0.bak"), "mine").unwrap();
        let backup = lab.installed().replace_with(&release, NOW, fine).unwrap();
        assert_eq!(backup, lab.path("apps/notes.appimage.v0.3.0-2.bak"));
        assert_eq!(lab.read("apps/notes.appimage.v0.3.0.bak"), b"mine");
        let old = lab.installed().kept(Version(0, 4, 0)).good.unwrap();
        assert_eq!(old.package, backup);
    }

    #[test]
    fn a_damaged_backup_does_not_hide_an_older_good_one() {
        let lab = Lab::new();
        for version in ["0.1.0", "0.2.0", "0.2.1", "0.9.0"] {
            lab.keep_old(version);
        }
        let app = lab.installed();
        assert_eq!(app.kept(NOW).good.unwrap().version, Version(0, 2, 1));
        assert!(app.kept(NOW).damaged.is_empty());
        for version in ["0.2.0", "0.2.1"] {
            let backup = format!("apps/notes.appimage.v{version}.bak");
            fs::write(lab.path(&backup), "bad").unwrap();
        }
        let kept = app.kept(NOW);
        let names = ["0.2.0", "0.2.1"].map(|v| format!("notes.appimage.v{v}.bak"));
        assert_eq!(kept.damaged, names);
        assert!(kept.warning().unwrap().contains(&names.join(", ")));
        let old = kept.good.unwrap();
        assert_eq!(old.version, Version(0, 1, 0));
        app.replace_with(&old, NOW, fine).unwrap();
        assert_eq!(lab.read("apps/notes.appimage"), package("older"));
        // A manifest that cannot be read says so too, unless its package is gone.
        let lab = Lab::new();
        lab.keep_old("0.1.0");
        lab.keep_old("0.2.0");
        let backup = lab.path("apps/notes.appimage.v0.2.0.bak");
        fs::write(beside(&backup, ".json"), "{\"app\": \"mark").unwrap();
        let kept = lab.installed().kept(NOW);
        assert_eq!(kept.good.unwrap().version, Version(0, 1, 0));
        assert_eq!(kept.damaged, ["notes.appimage.v0.2.0.bak"]);
        fs::remove_file(backup).unwrap();
        assert!(lab.installed().kept(NOW).damaged.is_empty());
        // Only damaged ones left.
        let lab = Lab::new();
        lab.keep_old("0.2.0");
        fs::write(lab.path("apps/notes.appimage.v0.2.0.bak"), "bad").unwrap();
        let kept = lab.installed().kept(NOW);
        assert_eq!((kept.good, kept.damaged.len()), (None, 1));
    }

    #[test]
    fn only_our_own_appimage_counts() {
        let lab = Lab::new();
        let app = Some(lab.path("apps/notes.appimage"));
        let mount = lab.path("mount");
        let inside = mount.join("usr/bin/markdown-notes");
        assert!(Installed::from(app.clone(), Some(mount.clone()), &inside).is_ok());
        assert!(Installed::from(None, Some(mount.clone()), &inside).is_err());
        assert!(Installed::from(app.clone(), None, &inside).is_err());
        // Started from a terminal that is an AppImage itself.
        let outside = Path::new("/usr/bin/markdown-notes");
        assert!(Installed::from(app.clone(), Some(mount.clone()), outside).is_err());
        assert!(Installed::from(app, Some("/".into()), &inside).is_err());
        let link = lab.path("apps/link");
        std::os::unix::fs::symlink(lab.path("apps/notes.appimage"), &link).unwrap();
        assert!(Installed::from(Some(link), Some(mount.clone()), &inside).is_err());
        let folder = lab.path("folder");
        std::os::unix::fs::symlink(lab.path("apps"), &folder).unwrap();
        let through = folder.join("notes.appimage");
        assert!(Installed::from(Some(through), Some(mount), &inside).is_err());
    }
}
