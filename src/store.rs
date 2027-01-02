//! Files on disk: a workspace folder that every operation is confined to.
//!
//! Notes are ordinary UTF-8 files. Nothing here silently replaces a file:
//! creating and moving refuse to overwrite, and saving checks that the file
//! still holds what we last read.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const MAX_NOTE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_DEPTH: usize = 32;

#[derive(Debug)]
pub enum StoreError {
    /// The path leaves the workspace or goes through a symbolic link.
    Outside,
    /// The workspace path no longer leads to the folder that was opened.
    RootChanged,
    BadName(&'static str),
    Exists(String),
    NotUtf8,
    TooBig,
    /// The file changed on disk since it was last read.
    Conflict,
    /// The file is no longer there.
    Missing,
    Io(io::Error),
    Trash(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Outside => write!(f, "The path leads outside the notes folder."),
            Self::RootChanged => write!(f, "The folder was moved or replaced. Open it again."),
            Self::BadName(why) => write!(f, "{why}"),
            Self::Exists(name) => write!(f, "“{name}” already exists. Nothing was replaced."),
            Self::NotUtf8 => write!(f, "The file is not UTF-8 text, so it cannot be opened."),
            Self::TooBig => write!(f, "The file is larger than 10 MB."),
            Self::Conflict => write!(f, "The file was changed by another program."),
            Self::Missing => write!(f, "The file is no longer on the disk."),
            Self::Io(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                write!(f, "Permission denied.")
            }
            Self::Io(e) => write!(f, "Disk error: {e}"),
            Self::Trash(e) => write!(f, "Not moved to the trash: {e}"),
        }
    }
}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::NotFound {
            Self::Missing
        } else {
            Self::Io(e)
        }
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    /// Relative to the workspace root.
    pub path: PathBuf,
    /// `Some` for folders.
    pub children: Option<Vec<Node>>,
    /// A Markdown file, or a folder with one at any depth.
    pub markdown: bool,
}

impl Node {
    pub fn is_dir(&self) -> bool {
        self.children.is_some()
    }
}

/// How the text was stored, so that saving does not rewrite line endings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Encoding {
    pub bom: bool,
    pub crlf: bool,
}

impl Encoding {
    pub fn decode(raw: &str) -> (Self, String) {
        let (bom, body) = match raw.strip_prefix('\u{feff}') {
            Some(rest) => (true, rest),
            None => (false, raw),
        };
        let newlines = body.matches('\n').count();
        // Mixed endings are left exactly as they are.
        let crlf = newlines > 0
            && body.matches("\r\n").count() == newlines
            && body.matches('\r').count() == newlines;
        let text = if crlf {
            body.replace("\r\n", "\n")
        } else {
            body.to_owned()
        };
        (Self { bom, crlf }, text)
    }

    pub fn encode(self, text: &str) -> String {
        let body = if self.crlf {
            text.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            text.to_owned()
        };
        if self.bom {
            format!("\u{feff}{body}")
        } else {
            body
        }
    }
}

pub const NOTE_KINDS: [&str; 3] = ["md", "markdown", "txt"];

pub fn is_note(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| NOTE_KINDS.contains(&e.to_lowercase().as_str()))
}

pub fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["md", "markdown"].contains(&e.to_lowercase().as_str()))
}

pub fn check_name(name: &str) -> Result<()> {
    let bad = |why| Err(StoreError::BadName(why));
    if name.trim().is_empty() {
        return bad("Enter a name.");
    }
    if name != name.trim() {
        return bad("A name cannot start or end with a space.");
    }
    if name.contains('/') || name.contains('\\') || name.chars().any(char::is_control) {
        return bad("A name cannot contain / or \\.");
    }
    if name.starts_with('.') {
        return bad("A name cannot start with a dot.");
    }
    if name.len() > 240 {
        return bad("The name is too long.");
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
    /// Device and inode of the folder. Its path is checked against this before
    /// every operation. An open handle would do too, but would keep a USB
    /// drive from being unmounted.
    identity: (u64, u64),
}

impl Workspace {
    pub fn open(root: &Path) -> Result<Self> {
        let root = fs::canonicalize(root)?;
        if !root.is_dir() {
            return Err(StoreError::Missing);
        }
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(&root)?;
        Ok(Self {
            root,
            identity: (meta.dev(), meta.ino()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Absolute path for `rel`, refusing `..`, absolute paths and symlinks.
    pub fn resolve(&self, rel: &Path) -> Result<PathBuf> {
        let mut out = self.root.clone();
        for part in rel.components() {
            match part {
                Component::Normal(p) => out.push(p),
                Component::CurDir => continue,
                _ => return Err(StoreError::Outside),
            }
            if fs::symlink_metadata(&out).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(StoreError::Outside);
            }
        }
        Ok(out)
    }

    /// The folder that was opened as the workspace, or an error if its path
    /// now leads anywhere else.
    fn root_fd(&self) -> Result<OwnedFd> {
        use rustix::fs::{CWD, Mode, OFlags, fstat, openat};
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let fd =
            openat(CWD, &self.root, flags, Mode::empty()).map_err(|_| StoreError::RootChanged)?;
        // Checked on the open handle, so it holds for all that follows.
        let stat = fstat(&fd).map_err(io::Error::from)?;
        if (stat.st_dev, stat.st_ino) == self.identity {
            Ok(fd)
        } else {
            Err(StoreError::RootChanged)
        }
    }

    /// Open the folder that holds `rel` without passing through any symlink.
    /// Work then goes through the open folder, so replacing a parent with a
    /// link afterwards cannot redirect it outside the workspace.
    fn parent(&self, rel: &Path) -> Result<Parent> {
        self.resolve(rel)?;
        let name = rel.file_name().ok_or(StoreError::Outside)?.to_owned();
        let root = self.root_fd()?;
        let fd = match rel.parent() {
            Some(d) if !d.as_os_str().is_empty() => open_dir(&root, d)?,
            _ => root,
        };
        Ok(Parent { fd, name })
    }

    /// Open a file for reading, refusing symlinks at every step.
    pub fn open_file(&self, rel: &Path) -> Result<File> {
        let file = self.parent(rel)?.open(false)?;
        // Opening a pipe or device could block or have side effects.
        if !file.metadata()?.is_file() {
            return Err(StoreError::Missing);
        }
        Ok(file)
    }

    /// What `rel` is, without following it if it is a symlink.
    fn kind(&self, rel: &Path) -> Option<fs::FileType> {
        let parent = self.parent(rel).ok()?;
        Some(fs::symlink_metadata(parent.path()).ok()?.file_type())
    }

    pub fn exists(&self, rel: &Path) -> bool {
        rel.as_os_str().is_empty() || self.kind(rel).is_some_and(|k| !k.is_symlink())
    }

    pub fn is_dir(&self, rel: &Path) -> bool {
        rel.as_os_str().is_empty() || self.kind(rel).is_some_and(|k| k.is_dir())
    }

    /// Folders and notes, folders first. Hidden files and symlinks are skipped.
    pub fn scan(&self) -> Result<Vec<Node>> {
        scan_dir(&self.root_fd()?, Path::new(""), 0)
    }

    /// The exact text on disk.
    pub fn read(&self, rel: &Path) -> Result<String> {
        let file = self.open_file(rel)?;
        read_text(file)
    }

    /// Replace the contents of `rel` atomically, if it still holds `expected`.
    pub fn save(&self, rel: &Path, raw: &str, expected: &str) -> Result<()> {
        self.save_with(rel, raw, expected, || {})
    }

    /// `between` runs after the check and before the swap, for tests.
    fn save_with(&self, rel: &Path, raw: &str, expected: &str, between: impl Fn()) -> Result<()> {
        check_size(raw)?;
        let parent = self.parent(rel)?;
        match parent.read() {
            Ok(now) if now == expected => {}
            Ok(_) | Err(StoreError::NotUtf8 | StoreError::TooBig) => {
                return Err(StoreError::Conflict);
            }
            Err(e) => return Err(e),
        }
        // Renaming over a read-only file would succeed, so refuse explicitly.
        let meta = parent.open(true)?.metadata()?;
        let mut tmp = tempfile::Builder::new()
            .prefix(".markdown-notes-")
            .tempfile_in(parent.dir())?;
        tmp.write_all(raw.as_bytes())?;
        tmp.as_file().set_permissions(meta.permissions())?;
        tmp.as_file().sync_all()?;
        between();
        if parent.swap(tmp.path())? {
            // The temporary name now holds the previous file. If another
            // program wrote it after our check, put it back.
            let old = open_nofollow(tmp.path(), false).map_err(StoreError::from);
            if !matches!(old.and_then(read_text), Ok(text) if text == expected) {
                parent.swap(tmp.path())?;
                let ours = open_nofollow(tmp.path(), false).map_err(StoreError::from);
                if !matches!(ours.and_then(read_text), Ok(text) if text == raw) {
                    // Written to yet again in between: never delete that.
                    let _ = tmp.keep();
                }
                return Err(StoreError::Conflict);
            }
        } else {
            // This file system cannot swap; replace after the check above.
            tmp.persist(parent.path())
                .map_err(|e| StoreError::Io(e.error))?;
        }
        sync_dir(&parent.dir());
        Ok(())
    }

    pub fn create_note(&self, dir: &Path, name: &str, raw: &str) -> Result<PathBuf> {
        check_name(name)?;
        let rel = dir.join(name);
        if !is_note(&rel) {
            return Err(StoreError::BadName("The name must end in .md or .txt."));
        }
        check_size(raw)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.parent(&rel)?.path())
            .map_err(|e| exists_or(e, name))?;
        file.write_all(raw.as_bytes())?;
        file.sync_all()?;
        Ok(rel)
    }

    pub fn create_dir(&self, dir: &Path, name: &str) -> Result<PathBuf> {
        check_name(name)?;
        let rel = dir.join(name);
        fs::create_dir(self.parent(&rel)?.path()).map_err(|e| exists_or(e, name))?;
        Ok(rel)
    }

    /// Rename or move without ever replacing an existing file.
    pub fn relocate(&self, from: &Path, dir: &Path, name: &str) -> Result<PathBuf> {
        check_name(name)?;
        let to = dir.join(name);
        if to == from {
            return Ok(to);
        }
        if to.starts_with(from) {
            return Err(StoreError::BadName("A folder cannot be moved into itself."));
        }
        if from.as_os_str().is_empty() {
            return Err(StoreError::Outside);
        }
        if !self.exists(from) {
            // Also reports a symlink or a replaced workspace as such.
            self.parent(from)?;
            return Err(StoreError::Missing);
        }
        if !self.is_dir(from) && !is_note(&to) {
            return Err(StoreError::BadName("The name must end in .md or .txt."));
        }
        let (source, target) = (self.parent(from)?, self.parent(&to)?);
        rename_noreplace(&source.path(), &target.path()).map_err(|e| exists_or(e, name))?;
        Ok(to)
    }

    pub fn trash(&self, rel: &Path) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let id = |path: &Path| fs::symlink_metadata(path).map(|m| (m.dev(), m.ino()));
        let path = self.resolve(rel)?;
        // The trash needs an ordinary path, so make sure it leads to the very
        // entry that the checked folder holds.
        if id(&self.parent(rel)?.path())? != id(&path)? {
            return Err(StoreError::Outside);
        }
        trash::delete(&path).map_err(|e| StoreError::Trash(e.to_string()))
    }

    /// `base.md`, or `base 2.md`, … whichever is free in `dir`.
    pub fn free_name(&self, dir: &Path, stem: &str, ext: &str) -> String {
        let dot = if ext.is_empty() { "" } else { "." };
        (1..)
            .map(|n| match n {
                1 => format!("{stem}{dot}{ext}"),
                n => format!("{stem} {n}{dot}{ext}"),
            })
            .find(|name| !self.exists(&dir.join(name)))
            .unwrap_or_default()
    }
}

/// Never write a note that could not be opened again.
fn check_size(raw: &str) -> Result<()> {
    if raw.len() as u64 > MAX_NOTE_BYTES {
        return Err(StoreError::TooBig);
    }
    Ok(())
}

fn fd_path(fd: &OwnedFd) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()))
}

/// Open a folder below `base`, refusing symlinks at every step.
fn open_dir(base: &OwnedFd, rel: &Path) -> Result<OwnedFd> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    use rustix::io::Errno;
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS;
    for _ in 0..8 {
        match openat2(base, rel, flags, Mode::empty(), resolve) {
            Ok(fd) => return Ok(fd),
            // The kernel asks for a retry if folders moved meanwhile.
            Err(Errno::AGAIN) => {}
            Err(Errno::LOOP | Errno::XDEV) => return Err(StoreError::Outside),
            Err(Errno::NOTDIR) => return Err(StoreError::Missing),
            Err(e) => return Err(io::Error::from(e).into()),
        }
    }
    Err(StoreError::Outside)
}

fn scan_dir(dir: &OwnedFd, rel: &Path, depth: usize) -> Result<Vec<Node>> {
    let mut nodes = Vec::new();
    for entry in fs::read_dir(fd_path(dir))?.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if name.starts_with('.') || kind.is_symlink() {
            continue;
        }
        let path = rel.join(&name);
        if kind.is_dir() {
            // An unreadable subfolder must not hide the rest of the tree.
            let children = if depth < MAX_DEPTH {
                open_dir(dir, Path::new(&name))
                    .and_then(|d| scan_dir(&d, &path, depth + 1))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            nodes.push(Node {
                name,
                path,
                markdown: children.iter().any(|n| n.markdown),
                children: Some(children),
            });
        } else if kind.is_file() && is_note(&path) {
            nodes.push(Node {
                name,
                markdown: is_markdown(&path),
                path,
                children: None,
            });
        }
    }
    nodes.sort_by_cached_key(|n| (!n.is_dir(), n.name.to_lowercase(), n.name.clone()));
    Ok(nodes)
}

/// An open folder and the name of an entry in it.
struct Parent {
    fd: OwnedFd,
    name: std::ffi::OsString,
}

impl Parent {
    /// The open folder itself, whatever its path has become.
    fn dir(&self) -> PathBuf {
        fd_path(&self.fd)
    }

    /// Only valid while `self` is alive, because it goes through the handle.
    fn path(&self) -> PathBuf {
        self.dir().join(&self.name)
    }

    fn open(&self, write: bool) -> Result<File> {
        open_nofollow(&self.path(), write).map_err(|e| {
            if e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
                StoreError::Outside
            } else {
                e.into()
            }
        })
    }

    fn read(&self) -> Result<String> {
        read_text(self.open(false)?)
    }

    /// Exchange `other` with the entry in one step. `false` if unsupported.
    fn swap(&self, other: &Path) -> io::Result<bool> {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        use rustix::io::Errno;
        match renameat_with(CWD, other, CWD, self.path(), RenameFlags::EXCHANGE) {
            Ok(()) => Ok(true),
            Err(Errno::INVAL | Errno::NOSYS) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}

fn open_nofollow(path: &Path, write: bool) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    OpenOptions::new()
        .read(!write)
        .write(write)
        .custom_flags(flags.bits() as i32)
        .open(path)
}

fn read_text(file: File) -> Result<String> {
    let mut bytes = Vec::new();
    file.take(MAX_NOTE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_NOTE_BYTES {
        return Err(StoreError::TooBig);
    }
    String::from_utf8(bytes).map_err(|_| StoreError::NotUtf8)
}

fn exists_or(e: io::Error, name: &str) -> StoreError {
    if e.kind() == io::ErrorKind::AlreadyExists {
        StoreError::Exists(name.to_owned())
    } else {
        e.into()
    }
}

fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        // Some network and FUSE file systems do not support the flag.
        Err(Errno::INVAL | Errno::NOSYS) => {
            if fs::symlink_metadata(to).is_ok() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            fs::rename(from, to)
        }
        Err(e) => Err(e.into()),
    }
}

fn sync_dir(dir: &Path) {
    // Not every file system can sync a directory; the data itself is synced.
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}

/// Write a private application file (settings, drafts) atomically.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Unsaved text kept outside the workspace, in case of a crash or a conflict.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Draft {
    pub file: PathBuf,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Drafts {
    dir: PathBuf,
}

/// Drafts on their way to new names.
#[must_use]
pub struct DraftMove(Vec<DraftStep>);

struct DraftStep {
    old: PathBuf,
    new: PathBuf,
    /// Where the draft that already had the new name is kept meanwhile.
    aside: Option<PathBuf>,
}

impl Drafts {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn slot(&self, file: &Path) -> PathBuf {
        // FNV-1a: stable between versions, unlike the standard hasher.
        let hash = file
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
                (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
            });
        self.dir.join(format!("{hash:016x}.json"))
    }

    pub fn put(&self, file: &Path, text: &str) -> io::Result<()> {
        let draft = Draft {
            file: file.to_owned(),
            text: text.to_owned(),
        };
        write_private(&self.slot(file), &serde_json::to_vec(&draft)?)
    }

    fn read(slot: &Path) -> Option<Draft> {
        serde_json::from_slice(&fs::read(slot).ok()?).ok()
    }

    pub fn get(&self, file: &Path) -> Option<Draft> {
        let draft = Self::read(&self.slot(file))?;
        (draft.file == file).then_some(draft)
    }

    /// Copy the drafts of `from`, and of everything in it, to their names
    /// under `to`. Finish with [`Self::end_move`]. An error changes nothing.
    pub fn begin_move(&self, from: &Path, to: &Path) -> io::Result<DraftMove> {
        let mut moving = DraftMove(Vec::new());
        match self.copy_all(from, to, &mut moving) {
            Ok(()) => Ok(moving),
            Err(e) => {
                self.end_move(moving, false)?;
                Err(e)
            }
        }
    }

    /// Drop the drafts under the old names if the files were moved, or else
    /// put everything back as it was.
    pub fn end_move(&self, moving: DraftMove, moved: bool) -> io::Result<()> {
        let mut result = Ok(());
        // Backwards, in case one name was both a source and a target.
        for step in moving.0.into_iter().rev() {
            if moved {
                self.remove(&step.old);
            } else if let Some(aside) = step.aside {
                // One failure must not keep the others from coming back.
                result = result.and(fs::rename(aside, self.slot(&step.new)));
            } else {
                self.remove(&step.new);
            }
        }
        result
    }

    fn copy_all(&self, from: &Path, to: &Path, moving: &mut DraftMove) -> io::Result<()> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let slots: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        for slot in slots {
            let Some(draft) = Self::read(&slot) else {
                continue;
            };
            let Some(new) = crate::settings::moved(&draft.file, from, to) else {
                continue;
            };
            // Skip anything set aside earlier; only live slots move.
            if slot != self.slot(&draft.file) {
                continue;
            }
            let aside = self.set_aside(&new)?;
            // Noted before writing, so that a failed write is undone too.
            moving.0.push(DraftStep {
                old: draft.file,
                new: new.clone(),
                aside,
            });
            self.put(&new, &draft.text)?;
        }
        Ok(())
    }

    /// A draft left by an earlier file of the same name is kept, not replaced.
    /// Returns where it went.
    fn set_aside(&self, file: &Path) -> io::Result<Option<PathBuf>> {
        let slot = self.slot(file);
        if !slot.exists() {
            return Ok(None);
        }
        let mut n = 1;
        loop {
            let free = slot.with_extension(format!("old-{n}.json"));
            if !free.exists() {
                fs::rename(&slot, &free)?;
                return Ok(Some(free));
            }
            n += 1;
        }
    }

    pub fn remove(&self, file: &Path) {
        let _ = fs::remove_file(self.slot(file));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::open(dir.path()).unwrap();
        (dir, ws)
    }

    #[test]
    fn scans_nested_folders_and_only_notes() {
        let (d, ws) = ws();
        fs::create_dir_all(d.path().join("Β/μέσα")).unwrap();
        for f in ["α.md", "z.TXT", "pic.png", ".hidden.md", "Β/μέσα/βαθιά.md"] {
            fs::write(d.path().join(f), "x").unwrap();
        }
        let tree = ws.scan().unwrap();
        let names: Vec<_> = tree.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["Β", "z.TXT", "α.md"]);
        let inner = &tree[0].children.as_ref().unwrap()[0];
        assert_eq!(
            inner.children.as_ref().unwrap()[0].path,
            Path::new("Β/μέσα/βαθιά.md")
        );
    }

    #[test]
    fn folders_know_whether_they_hold_markdown() {
        let (d, ws) = ws();
        for f in ["a/b/c/x.MD", "d/x.markdown", "e/x.txt", "f/pic.png", "g/h/"] {
            let path = d.path().join(f);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            if f.ends_with('/') {
                fs::create_dir_all(path).unwrap();
            } else {
                fs::write(path, "x").unwrap();
            }
        }
        let tree = ws.scan().unwrap();
        let found: Vec<_> = tree.iter().map(|n| (n.name.as_str(), n.markdown)).collect();
        assert_eq!(
            found,
            [
                ("a", true),
                ("d", true),
                ("e", false),
                ("f", false),
                ("g", false)
            ]
        );
    }

    #[test]
    fn paths_stay_inside_the_workspace() {
        let (d, ws) = ws();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.md"), "s").unwrap();
        std::os::unix::fs::symlink(outside.path(), d.path().join("link")).unwrap();
        for p in ["../x.md", "/etc/passwd", "a/../../x.md", "link/secret.md"] {
            assert!(
                matches!(ws.read(Path::new(p)), Err(StoreError::Outside)),
                "{p}"
            );
        }
        assert!(ws.scan().unwrap().is_empty());
        assert!(ws.create_note(Path::new(""), "../x.md", "").is_err());
        assert!(ws.create_note(Path::new("link"), "x.md", "").is_err());
    }

    #[test]
    fn nothing_is_overwritten() {
        let (d, ws) = ws();
        let top = Path::new("");
        ws.create_note(top, "a.md", "A").unwrap();
        ws.create_note(top, "b.md", "B").unwrap();
        ws.create_dir(top, "f").unwrap();
        ws.create_note(Path::new("f"), "a.md", "FA").unwrap();
        assert!(matches!(
            ws.create_note(top, "a.md", ""),
            Err(StoreError::Exists(_))
        ));
        assert!(matches!(
            ws.create_dir(top, "f"),
            Err(StoreError::Exists(_))
        ));
        let rename = ws.relocate(Path::new("a.md"), top, "b.md");
        assert!(matches!(rename, Err(StoreError::Exists(_))));
        let mv = ws.relocate(Path::new("a.md"), Path::new("f"), "a.md");
        assert!(matches!(mv, Err(StoreError::Exists(_))));
        let read = |p: &str| fs::read_to_string(d.path().join(p)).unwrap();
        assert_eq!(
            (read("a.md"), read("b.md"), read("f/a.md")),
            ("A".into(), "B".into(), "FA".into())
        );
        assert_eq!(ws.free_name(top, "a", "md"), "a 2.md");
    }

    #[test]
    fn moves_folders_but_not_into_themselves() {
        let (_d, ws) = ws();
        let top = Path::new("");
        ws.create_dir(top, "a").unwrap();
        ws.create_dir(top, "b").unwrap();
        ws.create_note(Path::new("a"), "n.md", "hi").unwrap();
        assert!(ws.relocate(Path::new("a"), Path::new("a"), "x").is_err());
        assert!(ws.relocate(Path::new(""), Path::new("b"), "x").is_err());
        ws.relocate(Path::new("a"), Path::new("b"), "a").unwrap();
        assert_eq!(ws.read(Path::new("b/a/n.md")).unwrap(), "hi");
    }

    #[test]
    fn save_is_atomic_and_detects_other_writers() {
        use std::os::unix::fs::PermissionsExt;
        let (d, ws) = ws();
        let n = ws.create_note(Path::new(""), "n.md", "one").unwrap();
        let abs = d.path().join("n.md");
        fs::set_permissions(&abs, fs::Permissions::from_mode(0o600)).unwrap();
        ws.save(&n, "δύο", "one").unwrap();
        assert_eq!(ws.read(&n).unwrap(), "δύο");
        assert_eq!(
            fs::metadata(&abs).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(&abs, "external").unwrap();
        assert!(matches!(
            ws.save(&n, "mine", "δύο"),
            Err(StoreError::Conflict)
        ));
        assert_eq!(ws.read(&n).unwrap(), "external");
        fs::remove_file(&abs).unwrap();
        assert!(matches!(
            ws.save(&n, "mine", "external"),
            Err(StoreError::Missing)
        ));
        assert!(!abs.exists());
        // No temporary files are left behind.
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[test]
    fn an_edit_between_check_and_save_is_not_lost() {
        let (d, ws) = ws();
        let n = ws.create_note(Path::new(""), "n.md", "one").unwrap();
        let abs = d.path().join("n.md");
        // Written in place, and replaced the way most editors do it.
        for replace in [false, true] {
            fs::write(&abs, "one").unwrap();
            let r = ws.save_with(&n, "mine", "one", || {
                if replace {
                    fs::write(d.path().join("t"), "theirs").unwrap();
                    fs::rename(d.path().join("t"), &abs).unwrap();
                } else {
                    fs::write(&abs, "theirs").unwrap();
                }
            });
            assert!(matches!(r, Err(StoreError::Conflict)));
            assert_eq!(ws.read(&n).unwrap(), "theirs");
            assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn a_parent_swapped_during_the_save_does_not_redirect_it() {
        let (d, ws) = ws();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("n.md"), "one").unwrap();
        ws.create_dir(Path::new(""), "a").unwrap();
        let n = ws.create_note(Path::new("a"), "n.md", "one").unwrap();
        let _ = ws.save_with(&n, "mine", "one", || {
            fs::rename(d.path().join("a"), d.path().join("b")).unwrap();
            std::os::unix::fs::symlink(outside.path(), d.path().join("a")).unwrap();
        });
        let out = fs::read_to_string(outside.path().join("n.md")).unwrap();
        assert_eq!(
            (out.as_str(), fs::read_dir(outside.path()).unwrap().count()),
            ("one", 1)
        );
        // The text went to the folder that was open, under its new name.
        assert_eq!(fs::read_to_string(d.path().join("b/n.md")).unwrap(), "mine");
    }

    #[test]
    fn read_only_files_are_not_replaced() {
        let (d, ws) = ws();
        let n = ws.create_note(Path::new(""), "n.md", "one").unwrap();
        let abs = d.path().join("n.md");
        let mut p = fs::metadata(&abs).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&abs, p).unwrap();
        assert!(ws.save(&n, "two", "one").is_err());
        assert_eq!(ws.read(&n).unwrap(), "one");
    }

    #[test]
    fn rejects_binary_and_bad_names() {
        let (d, ws) = ws();
        fs::write(d.path().join("b.txt"), [0xff, 0xfe, 0]).unwrap();
        assert!(matches!(
            ws.read(Path::new("b.txt")),
            Err(StoreError::NotUtf8)
        ));
        for name in ["", " a", "a/b", ".x", "a\nb", ".."] {
            assert!(check_name(name).is_err(), "{name:?}");
        }
        assert!(ws.create_note(Path::new(""), "a.exe", "").is_err());
    }

    #[test]
    fn line_endings_survive_a_round_trip() {
        for raw in ["a\r\nb\r\n", "\u{feff}a\nb", "a\r\nb\nc", "απλό", ""] {
            let (enc, text) = Encoding::decode(raw);
            assert_eq!(enc.encode(&text), raw);
        }
        assert_eq!(Encoding::decode("a\r\nb").1, "a\nb");
    }

    #[test]
    fn a_replaced_ancestor_or_root_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let p = |s: &str| d.path().join(s);
        for (moved, back) in [("base", "previous"), ("base/notes", "base/previous")] {
            let _ = fs::remove_dir_all(p("base"));
            let _ = fs::remove_dir_all(p("previous"));
            let _ = fs::remove_dir_all(p("out"));
            fs::create_dir_all(p("base/notes")).unwrap();
            fs::create_dir_all(p("out/notes")).unwrap();
            fs::write(p("base/notes/a.md"), "same").unwrap();
            fs::write(p("out/notes/a.md"), "same").unwrap();
            fs::write(p("out/a.md"), "same").unwrap();
            let ws = Workspace::open(&p("base/notes")).unwrap();
            fs::rename(p(moved), p(back)).unwrap();
            std::os::unix::fs::symlink(p("out"), p(moved)).unwrap();

            let a = Path::new("a.md");
            let top = Path::new("");
            let refused = |r: Result<()>| assert!(matches!(r, Err(StoreError::RootChanged)));
            refused(ws.save(a, "mine", "same"));
            refused(ws.read(a).map(|_| ()));
            refused(ws.scan().map(|_| ()));
            refused(ws.create_note(top, "new.md", "").map(|_| ()));
            refused(ws.create_dir(top, "new").map(|_| ()));
            refused(ws.relocate(a, top, "b.md").map(|_| ()));
            refused(ws.trash(a));
            assert!(!ws.exists(a));
            assert_eq!(fs::read_to_string(p("out/notes/a.md")).unwrap(), "same");
            assert_eq!(fs::read_dir(p("out/notes")).unwrap().count(), 1);
            assert_eq!(fs::read_dir(p("out")).unwrap().count(), 2);
            fs::remove_file(p(moved)).unwrap();
        }
    }

    /// Every file of the recovery folder with its contents.
    fn snapshot(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let files = fs::read_dir(dir).unwrap().flatten();
        files
            .map(|e| (e.path(), fs::read(e.path()).unwrap()))
            .collect()
    }

    #[test]
    fn drafts_follow_a_folder_and_never_replace_one() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("recovery");
        let drafts = Drafts::new(dir.clone());
        let p = Path::new;
        drafts.put(p("/w/a/1.md"), "ένα").unwrap();
        drafts.put(p("/w/a/3.md"), "τρία").unwrap();
        drafts.put(p("/w/ab/2.md"), "άλλο").unwrap();
        drafts.put(p("/w/b/1.md"), "παλιό").unwrap();
        let before = snapshot(&dir);

        // The move failed: every draft is where it was, byte for byte.
        let moving = drafts.begin_move(p("/w/a"), p("/w/b")).unwrap();
        assert_ne!(snapshot(&dir), before);
        drafts.end_move(moving, false).unwrap();
        assert_eq!(snapshot(&dir), before);
        // Also when a folder would have gone into itself.
        let moving = drafts.begin_move(p("/w"), p("/w/a")).unwrap();
        drafts.end_move(moving, false).unwrap();
        assert_eq!(snapshot(&dir), before);

        let moving = drafts.begin_move(p("/w/a"), p("/w/b")).unwrap();
        drafts.end_move(moving, true).unwrap();
        let text = |file: &str| drafts.get(p(file)).map(|d| d.text);
        assert_eq!(text("/w/b/1.md").as_deref(), Some("ένα"));
        assert_eq!(text("/w/b/3.md").as_deref(), Some("τρία"));
        assert_eq!(text("/w/ab/2.md").as_deref(), Some("άλλο"));
        assert_eq!((text("/w/a/1.md"), text("/w/a/3.md")), (None, None));
        let kept = snapshot(&dir);
        let mut kept = kept.keys().filter_map(|f| Drafts::read(f));
        assert!(kept.any(|d| d.text == "παλιό"));
    }

    #[test]
    fn a_half_done_draft_move_is_undone() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("recovery");
        let drafts = Drafts::new(dir.clone());
        let p = Path::new;
        for n in 0..6 {
            drafts
                .put(&p("/w/a").join(format!("{n}.md")), "από")
                .unwrap();
            if n != 3 {
                drafts
                    .put(&p("/w/b").join(format!("{n}.md")), "προς")
                    .unwrap();
            }
        }
        // A folder in the place of one target makes writing that draft fail,
        // whatever the order in which they are visited.
        let blocked = drafts.slot(p("/w/b/3.md"));
        let mut moving = DraftMove(Vec::new());
        let before = snapshot(&dir);
        drafts.copy_all(p("/w/a"), p("/w/b"), &mut moving).unwrap();
        assert_eq!(moving.0.len(), 6);
        fs::remove_file(&blocked).unwrap();
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("x"), "").unwrap();
        assert!(drafts.put(p("/w/b/3.md"), "από").is_err());
        let _ = drafts.end_move(moving, false);
        fs::remove_dir_all(&blocked).unwrap();
        assert_eq!(snapshot(&dir), before);
    }

    #[test]
    fn the_size_limit_holds_for_the_encoded_bytes() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::open(d.path()).unwrap();
        let top = Path::new("");
        let a = ws.create_note(top, "a.md", "x").unwrap();
        let max = MAX_NOTE_BYTES as usize;
        // Greek letters take two bytes each, and a line break two in CRLF.
        let greek = "α".repeat(max / 2);
        ws.save(&a, &greek, "x").unwrap();
        assert_eq!(ws.read(&a).unwrap().len(), max);
        let enc = Encoding::decode("\u{feff}\r\n").0;
        for big in [format!("{greek}x"), enc.encode(&"\n".repeat(max / 2))] {
            assert!(matches!(ws.save(&a, &big, &greek), Err(StoreError::TooBig)));
            assert!(matches!(
                ws.create_note(top, "b.md", &big),
                Err(StoreError::TooBig)
            ));
        }
        assert_eq!(ws.read(&a).unwrap(), greek);
        assert!(!d.path().join("b.md").exists());
    }

    #[test]
    fn drafts_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let drafts = Drafts::new(d.path().join("recovery"));
        let f = Path::new("/w/σημείωση.md");
        assert!(drafts.get(f).is_none());
        drafts.put(f, "κείμενο").unwrap();
        assert_eq!(drafts.get(f).unwrap().text, "κείμενο");
        drafts.remove(f);
        assert!(drafts.get(f).is_none());
    }
}
