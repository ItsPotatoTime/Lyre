//! File operations on cloud drives: copy and move between any two drives and
//! between drives and local folders, rename, delete, new folder, and the
//! download and upload behind opening a cloud file. Each runs on a worker
//! thread, reports progress and stops when asked.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{Account, CloudMsg, Loc, Provider, SavedClient, Secrets, Sender, cache, describe};

/// One end of a transfer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    Local(PathBuf),
    Cloud(Loc),
}

impl End {
    /// Read a path as Lyre's rows carry it.
    pub fn parse(path: &str) -> End {
        match Loc::parse(path) {
            Some(loc) => End::Cloud(loc),
            None => End::Local(PathBuf::from(path)),
        }
    }

    fn name(&self) -> String {
        match self {
            End::Local(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            End::Cloud(l) => l.name().to_string(),
        }
    }

    fn join(&self, name: &str) -> End {
        match self {
            End::Local(p) => End::Local(p.join(name)),
            End::Cloud(l) => End::Cloud(l.join(name)),
        }
    }
}

/// What a cloud job needs to reach the drives.
#[derive(Clone)]
pub struct Ctx {
    pub accounts: Vec<Account>,
    pub clients: Vec<SavedClient>,
    pub secrets: Arc<dyn Secrets>,
    /// Where opened files are kept (see `cache`).
    pub cache: PathBuf,
}

impl Ctx {
    fn account(&self, id: &str) -> Result<&Account, String> {
        self.accounts.iter().find(|a| a.id == id).ok_or_else(|| "That drive is no longer linked.".to_string())
    }

    /// The operator that serves a location, and the location as it sees it.
    fn at(&self, loc: &Loc) -> Result<(opendal::blocking::Operator, Loc), String> {
        super::resolve(self.account(&loc.account)?, self.secrets.as_ref(), &self.clients, loc)
    }

    /// Whether two locations are served by one operator, so one can be renamed
    /// or copied onto the other on the server.
    fn same_store(&self, a: &Loc, b: &Loc) -> bool {
        a.account == b.account
            && self.account(&a.account).is_ok_and(|acc| {
                !super::seafile::is_account_drive(acc) || super::seafile::library_of(a) == super::seafile::library_of(b)
            })
    }

    /// Whether a location is a Seafile library itself, which only Seafile changes.
    fn is_library(&self, loc: &Loc) -> bool {
        !loc.path.is_empty()
            && !loc.path.contains('/')
            && self.account(&loc.account).is_ok_and(super::seafile::is_account_drive)
    }
}

/// A job for the cloud worker.
#[derive(Clone, Debug)]
pub enum Job {
    /// Copy or move items into a folder. At least one side is a cloud drive.
    Transfer { sources: Vec<End>, target: End, mv: bool },
    Delete { items: Vec<Loc> },
    Rename { from: Loc, to: String },
    NewFolder { parent: Loc, name: String },
    /// Get a file ready to open: the kept copy when the drive still has the
    /// same file, a fresh download when it changed.
    Open { loc: Loc },
    /// Put a saved cached copy back where it came from.
    Upload { from: PathBuf, to: Loc },
}

impl Job {
    pub fn label(&self) -> &'static str {
        match self {
            Job::Transfer { mv: true, .. } => "Moving",
            Job::Transfer { .. } => "Copying",
            Job::Delete { .. } => "Deleting",
            Job::Rename { .. } => "Renaming",
            Job::NewFolder { .. } => "Creating",
            Job::Open { .. } => "Opening",
            Job::Upload { .. } => "Uploading",
        }
    }
}

/// Progress and outcome of a job.
#[derive(Clone, Debug)]
pub enum OpMsg {
    Progress { name: String, done: usize, total: usize, bytes: u64, total_bytes: u64 },
    Done {
        label: &'static str,
        result: Result<usize, String>,
        /// Cloud folders whose listing changed, to reload if on screen.
        touched: Vec<Loc>,
        /// A downloaded file, ready to be opened.
        downloaded: Option<(Loc, PathBuf)>,
        /// Something to tell the person beyond the outcome.
        note: Option<String>,
    },
}

/// Whether a delete on this provider can be taken back in the service itself.
pub fn delete_recoverable(provider: Provider) -> bool {
    matches!(provider, Provider::GoogleDrive | Provider::OneDrive | Provider::Dropbox | Provider::Seafile)
}

/// Run a job to its end. Never panics on a bad drive: every failure is
/// reported in `Done`.
pub fn run(job: Job, ctx: Ctx, cancel: Arc<AtomicBool>, out: Sender) {
    let label = job.label();
    let mut w = Work { ctx, cancel, out: out.clone(), done: 0, total: 0, bytes: 0, total_bytes: 0, touched: Vec::new(), note: None };
    let mut downloaded = None;
    let result = match job {
        Job::Transfer { sources, target, mv } => w.transfer(sources, target, mv),
        Job::Delete { items } => w.delete(items),
        Job::Rename { from, to } => w.rename(from, &to),
        Job::NewFolder { parent, name } => w.new_folder(parent, &name),
        Job::Open { loc } => w.open(&loc).map(|path| {
            downloaded = Some((loc, path));
            1
        }),
        Job::Upload { from, to } => w.upload(&from, to),
    };
    out.send(CloudMsg::Op(OpMsg::Done { label, result, touched: w.touched, downloaded, note: w.note }));
}

struct Work {
    ctx: Ctx,
    cancel: Arc<AtomicBool>,
    out: Sender,
    done: usize,
    total: usize,
    bytes: u64,
    total_bytes: u64,
    touched: Vec<Loc>,
    note: Option<String>,
}

const CANCELLED: &str = "Stopped";

impl Work {
    fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) { Err(CANCELLED.into()) } else { Ok(()) }
    }

    fn report(&self, name: &str) {
        self.out.send(CloudMsg::Op(OpMsg::Progress {
            name: name.to_string(),
            done: self.done,
            total: self.total,
            bytes: self.bytes,
            total_bytes: self.total_bytes,
        }));
    }

    fn touch(&mut self, loc: Option<Loc>) {
        if let Some(loc) = loc
            && !self.touched.contains(&loc)
        {
            self.touched.push(loc);
        }
    }

    fn is_dir(&self, end: &End) -> Result<bool, String> {
        match end {
            End::Local(p) => Ok(p.is_dir()),
            End::Cloud(l) if l.is_root() => Ok(true),
            End::Cloud(l) => {
                let (op, l) = self.ctx.at(l)?;
                if l.is_root() {
                    return Ok(true);
                }
                // Only "not found" means "not this kind": any other failure, a
                // server that does not answer most of all, ends the job at once.
                match op.stat(&l.dir_path()) {
                    Ok(m) if m.is_dir() => return Ok(true),
                    Err(e) if e.kind() != opendal::ErrorKind::NotFound => return Err(describe(e)),
                    _ => {}
                }
                match op.stat(&l.path) {
                    Ok(m) => return Ok(m.is_dir()),
                    Err(e) if e.kind() != opendal::ErrorKind::NotFound => return Err(describe(e)),
                    Err(_) => {}
                }
                // Object stores have no folders of their own, only names that
                // share a prefix: one is a folder when something is listed in it.
                match op.list(&l.dir_path()) {
                    Ok(items) => Ok(items.iter().any(|i| i.path() != l.dir_path())),
                    Err(e) if e.kind() == opendal::ErrorKind::NotFound => Ok(false),
                    Err(e) => Err(describe(e)),
                }
            }
        }
    }

    fn exists(&self, end: &End) -> Result<bool, String> {
        match end {
            End::Local(p) => Ok(p.exists()),
            End::Cloud(l) => {
                let (op, l) = self.ctx.at(l)?;
                if l.is_root() {
                    return Ok(true);
                }
                Ok(op.exists(&l.path).map_err(describe)? || op.exists(&l.dir_path()).map_err(describe)?)
            }
        }
    }

    /// The name to write under: the source's own, numbered when taken, as a
    /// paste into a folder that has it already does locally.
    fn free_name(&self, target: &End, name: &str) -> Result<End, String> {
        let first = target.join(name);
        if !self.exists(&first)? {
            return Ok(first);
        }
        let (stem, ext) = match name.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
            _ => (name.to_string(), String::new()),
        };
        for n in 2..1000 {
            let next = target.join(&format!("{stem} ({n}){ext}"));
            if !self.exists(&next)? {
                return Ok(next);
            }
        }
        Err(format!("There are too many copies of {name} there already."))
    }

    fn transfer(&mut self, sources: Vec<End>, target: End, mv: bool) -> Result<usize, String> {
        if let End::Cloud(t) = &target {
            self.ctx.at(t)?;
            self.touch(Some(t.clone()));
        }
        self.total = sources.len();
        self.report("");
        for src in sources {
            self.check()?;
            let name = src.name();
            if name.is_empty() {
                return Err("The root of a drive cannot be copied as an item.".into());
            }
            // A folder into itself would never end.
            if let (End::Cloud(s), End::Cloud(t)) = (&src, &target)
                && s.account == t.account
                && (t.path == s.path || t.path.starts_with(&format!("{}/", s.path)))
                && !s.path.is_empty()
            {
                return Err(format!("{name} cannot go inside itself."));
            }
            if let End::Cloud(s) = &src
                && mv
                && self.ctx.is_library(s)
            {
                return Err(super::seafile::LIBRARY_ITSELF.into());
            }
            let dst = self.free_name(&target, &name)?;
            if let End::Cloud(s) = &src
                && mv
            {
                self.touch(s.parent());
            }
            if mv && self.move_in_place(&src, &dst)? {
                if let (End::Cloud(s), End::Cloud(d)) = (&src, &dst) {
                    self.cache_moved(s, Some(d));
                }
                self.done += 1;
                self.report(&name);
                continue;
            }
            self.copy_item(&src, &dst)?;
            if mv {
                self.check()?;
                self.remove(&src)?;
                if let End::Cloud(s) = &src {
                    self.cache_moved(s, None);
                }
            }
            self.done += 1;
            self.report(&name);
        }
        Ok(self.done)
    }

    /// A move within one drive is a rename on the server when it offers one.
    fn move_in_place(&mut self, src: &End, dst: &End) -> Result<bool, String> {
        let (End::Cloud(s), End::Cloud(d)) = (src, dst) else { return Ok(false) };
        if !self.ctx.same_store(s, d) {
            return Ok(false);
        }
        let (op, s) = self.ctx.at(s)?;
        let (_, d) = self.ctx.at(d)?;
        if !op.info().capability().rename() {
            return Ok(false);
        }
        let dir = self.is_dir(src)?;
        let (from, to) = if dir { (s.dir_path(), d.dir_path()) } else { (s.path.clone(), d.path.clone()) };
        match op.rename(&from, &to) {
            Ok(()) => Ok(true),
            // A folder rename some services refuse falls back to copy and delete.
            Err(e) if e.kind() == opendal::ErrorKind::Unsupported || dir => Ok(false),
            Err(e) => Err(describe(e)),
        }
    }

    fn copy_item(&mut self, src: &End, dst: &End) -> Result<(), String> {
        self.check()?;
        if self.is_dir(src)? {
            self.make_dir(dst)?;
            for child in self.children(src)? {
                let name = child.name();
                self.copy_item(&child, &dst.join(&name))?;
            }
            return Ok(());
        }
        // Server-side copy within one drive moves no bytes through this machine.
        if let (End::Cloud(s), End::Cloud(d)) = (src, dst)
            && self.ctx.same_store(s, d)
        {
            let (op, s) = self.ctx.at(s)?;
            let (_, d) = self.ctx.at(d)?;
            if op.info().capability().copy() {
                op.copy(&s.path, &d.path).map_err(describe)?;
                return Ok(());
            }
        }
        self.stream(src, dst)
    }

    fn children(&self, dir: &End) -> Result<Vec<End>, String> {
        match dir {
            End::Local(p) => {
                let mut out = Vec::new();
                for e in std::fs::read_dir(p).map_err(|e| e.to_string())? {
                    out.push(End::Local(e.map_err(|e| e.to_string())?.path()));
                }
                Ok(out)
            }
            End::Cloud(l) => {
                let (op, inner) = self.ctx.at(l)?;
                Ok(super::list(&op, &inner)?.into_iter().map(|i| End::Cloud(l.join(&i.name))).collect())
            }
        }
    }

    fn make_dir(&self, dst: &End) -> Result<(), String> {
        match dst {
            End::Local(p) => std::fs::create_dir_all(p).map_err(|e| e.to_string()),
            End::Cloud(l) => {
                let (op, l) = self.ctx.at(l)?;
                op.create_dir(&l.dir_path()).map_err(describe)
            }
        }
    }

    /// Copy a file's bytes from one end to the other, in chunks, so progress
    /// moves and a stop takes effect between chunks.
    fn stream(&mut self, src: &End, dst: &End) -> Result<(), String> {
        let name = src.name();
        let (mut reader, size): (Box<dyn Read>, u64) = match src {
            End::Local(p) => {
                let f = std::fs::File::open(p).map_err(|e| format!("{name}: {e}"))?;
                let size = f.metadata().map(|m| m.len()).unwrap_or(0);
                (Box::new(f), size)
            }
            End::Cloud(l) => {
                let (op, l) = self.ctx.at(l)?;
                let meta = op.stat(&l.path).map_err(describe)?;
                if super::is_google_native(meta.content_type()) {
                    return Err(format!("{name} is a Google document with no file to copy. Open it in the browser instead."));
                }
                let r = op.reader(&l.path).map_err(describe)?.into_std_read(..).map_err(describe)?;
                (Box::new(r), meta.content_length())
            }
        };
        self.total_bytes += size;
        let mut writer: Box<dyn WriteClose> = match dst {
            End::Local(p) => {
                if let Some(parent) = p.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                Box::new(LocalWrite(std::fs::File::create(p).map_err(|e| format!("{name}: {e}"))?))
            }
            End::Cloud(l) => {
                let (op, l) = self.ctx.at(l)?;
                Box::new(CloudWrite(op.writer(&l.path).map_err(describe)?.into_std_write()))
            }
        };
        let mut buf = vec![0u8; 1 << 20];
        let mut last = std::time::Instant::now();
        loop {
            if let Err(e) = self.check() {
                drop(writer);
                self.discard(dst);
                return Err(e);
            }
            let n = reader.read(&mut buf).map_err(|e| format!("{name}: {e}"))?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n]).map_err(|e| format!("{name}: {e}"))?;
            self.bytes += n as u64;
            if last.elapsed() >= std::time::Duration::from_millis(100) {
                last = std::time::Instant::now();
                self.report(&name);
            }
        }
        writer.finish().map_err(|e| format!("{name}: {e}"))?;
        self.report(&name);
        Ok(())
    }

    /// Remove a half-written copy after a stop.
    fn discard(&self, dst: &End) {
        match dst {
            End::Local(p) => {
                let _ = std::fs::remove_file(p);
            }
            End::Cloud(l) => {
                if let Ok((op, l)) = self.ctx.at(l) {
                    let _ = op.delete(&l.path);
                }
            }
        }
    }

    fn remove(&mut self, end: &End) -> Result<(), String> {
        match end {
            End::Local(p) if p.is_dir() => std::fs::remove_dir_all(p).map_err(|e| e.to_string()),
            End::Local(p) => std::fs::remove_file(p).map_err(|e| e.to_string()),
            End::Cloud(outer) => {
                let (op, l) = self.ctx.at(outer)?;
                if self.is_dir(end)? {
                    let recursive = opendal::options::DeleteOptions { recursive: true, ..Default::default() };
                    match op.delete_options(&l.dir_path(), recursive) {
                        // A service that cannot delete a tree in one call has its
                        // contents removed one by one, deepest first.
                        Err(e) if e.kind() == opendal::ErrorKind::Unsupported => {
                            for child in self.children(end)? {
                                self.remove(&child)?;
                            }
                            op.delete(&l.dir_path()).map_err(describe)
                        }
                        other => other.map_err(describe),
                    }
                } else {
                    op.delete(&l.path).map_err(describe)
                }
            }
        }
    }

    fn delete(&mut self, items: Vec<Loc>) -> Result<usize, String> {
        self.total = items.len();
        for loc in items {
            self.check()?;
            if loc.is_root() {
                return Err("A drive's root cannot be deleted.".into());
            }
            if self.ctx.is_library(&loc) {
                return Err(super::seafile::LIBRARY_ITSELF.into());
            }
            self.touch(loc.parent());
            self.remove(&End::Cloud(loc.clone()))?;
            self.cache_moved(&loc, None);
            self.done += 1;
            self.report(loc.name());
        }
        Ok(self.done)
    }

    fn rename(&mut self, from: Loc, to: &str) -> Result<usize, String> {
        let to = to.trim();
        if to.is_empty() || to.contains(['/', '\\']) || to == "." || to == ".." {
            return Err("That name cannot be used.".into());
        }
        let parent = from.parent().ok_or("A drive's root has no name to change.")?;
        if self.ctx.is_library(&from) {
            return Err(super::seafile::LIBRARY_ITSELF.into());
        }
        let dst = parent.join(to);
        self.touch(Some(parent));
        if self.exists(&End::Cloud(dst.clone()))? {
            return Err(format!("{to} is already there."));
        }
        if !self.move_in_place(&End::Cloud(from.clone()), &End::Cloud(dst.clone()))? {
            self.copy_item(&End::Cloud(from.clone()), &End::Cloud(dst.clone()))?;
            self.remove(&End::Cloud(from.clone()))?;
        }
        self.cache_moved(&from, Some(&dst));
        Ok(1)
    }

    fn new_folder(&mut self, parent: Loc, name: &str) -> Result<usize, String> {
        let name = name.trim();
        if name.is_empty() || name.contains(['/', '\\']) {
            return Err("That name cannot be used.".into());
        }
        self.ctx.at(&parent)?;
        self.touch(Some(parent.clone()));
        let End::Cloud(dst) = self.free_name(&End::Cloud(parent), name)? else { unreachable!() };
        self.make_dir(&End::Cloud(dst))?;
        Ok(1)
    }

    /// Get a file ready to open. A kept copy that matches the drive opens with
    /// no download; one edited here goes back up first; a file changed on the
    /// drive comes down again. Edits made here are never overwritten.
    fn open(&mut self, loc: &Loc) -> Result<PathBuf, String> {
        self.total = 1;
        let root = self.ctx.cache.clone();
        let to = cache::copy_path(&root, loc);
        let mut index = cache::load(&root, &loc.account);
        let entry = index.files.get(&loc.path).cloned();
        let have = entry.is_some() && to.is_file();
        let edited = have && index.edited(&root, loc);
        let offline = |w: &mut Self| {
            w.note = Some(format!(
                "The drive did not answer, so this is the copy of {} from last time. It may be out of date.",
                loc.name()
            ));
        };
        let (op, inner) = match self.ctx.at(loc) {
            Ok(found) => found,
            Err(e) if have && e != super::seafile::LOCKED && e != super::SIGNED_OUT => {
                offline(self);
                return Ok(to);
            }
            Err(e) => return Err(e),
        };
        let now = match op.stat(&inner.path) {
            Ok(meta) => cache::Version::of(&meta),
            // Offline: the copy from last time is better than nothing.
            Err(e) if e.kind() != opendal::ErrorKind::NotFound && have => {
                offline(self);
                return Ok(to);
            }
            Err(e) => return Err(describe(e)),
        };
        if let Some(entry) = entry.filter(|_| have) {
            if entry.remote.same(&now) {
                if edited {
                    self.put_back(&to, loc, &mut index)?;
                }
                return Ok(to);
            }
            if edited {
                // Changed in both places: the drive's version is kept beside it.
                let copy = self.keep_drive_version(loc)?;
                self.put_back(&to, loc, &mut index)?;
                self.note = Some(format!(
                    "{} changed on the drive and here. Your version is on the drive now; the drive's is kept as {copy}.",
                    loc.name()
                ));
                return Ok(to);
            }
        }
        // Download beside the copy and swap it in, so a failure halfway leaves
        // the old copy whole.
        let part = to.with_file_name(format!(".{}.lyre-part", loc.name()));
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if let Err(e) = self.stream(&End::Cloud(loc.clone()), &End::Local(part.clone())) {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        std::fs::rename(&part, &to).map_err(|e| e.to_string())?;
        let local = cache::local_state(&to).unwrap_or_default();
        index.files.insert(loc.path.clone(), cache::Entry { remote: now, local });
        cache::save(&root, &loc.account, &index)?;
        Ok(to)
    }

    /// Keep the kept copies in step with a rename, a move within one drive
    /// (`to`), or a delete or a move away (`None`).
    fn cache_moved(&self, from: &Loc, to: Option<&Loc>) {
        let root = &self.ctx.cache;
        let mut index = cache::load(root, &from.account);
        match to {
            Some(to) if to.account == from.account => index.rename(root, from, to),
            _ => index.forget(root, from),
        }
        let _ = cache::save(root, &from.account, &index);
    }

    /// Copy the drive's version of a file to "name (cloud copy)" beside it.
    fn keep_drive_version(&mut self, loc: &Loc) -> Result<String, String> {
        let parent = loc.parent().ok_or("A drive's root cannot be opened.")?;
        let name = loc.name();
        let copy_name = match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => format!("{stem} (cloud copy).{ext}"),
            _ => format!("{name} (cloud copy)"),
        };
        let dst = self.free_name(&End::Cloud(parent.clone()), &copy_name)?;
        self.copy_item(&End::Cloud(loc.clone()), &dst)?;
        self.touch(Some(parent));
        Ok(dst.name())
    }

    /// Upload a kept copy and record that it now matches the drive.
    fn put_back(&mut self, from: &Path, to: &Loc, index: &mut cache::Index) -> Result<(), String> {
        self.touch(to.parent());
        self.stream(&End::Local(from.to_path_buf()), &End::Cloud(to.clone()))?;
        let (op, inner) = self.ctx.at(to)?;
        let remote = op.stat(&inner.path).map(|m| cache::Version::of(&m)).map_err(describe)?;
        let local = cache::local_state(from).unwrap_or_default();
        index.files.insert(to.path.clone(), cache::Entry { remote, local });
        cache::save(&self.ctx.cache, &to.account, index)
    }

    /// Put a saved copy back. When the drive changed since the copy came down,
    /// its version is kept as "name (cloud copy)" first, so neither is lost.
    fn upload(&mut self, from: &Path, to: Loc) -> Result<usize, String> {
        self.total = 1;
        let mut index = cache::load(&self.ctx.cache, &to.account);
        let known = from == cache::copy_path(&self.ctx.cache, &to);
        if let Some(entry) = index.files.get(&to.path).filter(|_| known).cloned() {
            let (op, inner) = self.ctx.at(&to)?;
            if let Ok(meta) = op.stat(&inner.path)
                && !entry.remote.same(&cache::Version::of(&meta))
            {
                let copy = self.keep_drive_version(&to)?;
                self.note = Some(format!(
                    "{} changed on the drive while you edited it. Your version is saved; the drive's is kept as {copy}.",
                    to.name()
                ));
            }
        }
        if known {
            self.put_back(from, &to, &mut index)?;
        } else {
            self.touch(to.parent());
            self.stream(&End::Local(from.to_path_buf()), &End::Cloud(to))?;
        }
        Ok(1)
    }
}

/// A writer that must be told it is finished, so an upload commits.
trait WriteClose: Write {
    fn finish(&mut self) -> std::io::Result<()>;
}

struct LocalWrite(std::fs::File);
impl Write for LocalWrite {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}
impl WriteClose for LocalWrite {
    fn finish(&mut self) -> std::io::Result<()> {
        self.0.sync_all()
    }
}

struct CloudWrite(opendal::blocking::StdWriter);
impl Write for CloudWrite {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}
impl WriteClose for CloudWrite {
    fn finish(&mut self) -> std::io::Result<()> {
        self.0.close()
    }
}

/// The system cache directory Lyre keeps cloud copies in.
pub fn cache_root() -> PathBuf {
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Caches"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")));
    base.unwrap_or_else(std::env::temp_dir).join("Lyre").join("cloud")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::{MemorySecrets, memory_drive, new_account_id};
    use std::collections::BTreeMap;

    fn drive(nick: &str) -> Account {
        Account {
            id: format!("mem{}", new_account_id()),
            provider: Provider::Memory,
            nickname: nick.into(),
            email: String::new(),
            options: BTreeMap::new(),
            builtin: false,
        }
    }

    fn run_job(job: Job, accounts: Vec<Account>) -> (Result<usize, String>, Vec<Loc>, Vec<OpMsg>) {
        let ctx = Ctx { accounts, clients: Vec::new(), secrets: Arc::new(MemorySecrets::default()), cache: std::env::temp_dir().join("lyre-cloud-ops-cache") };
        run_job_in(job, &ctx)
    }

    fn run_job_in(job: Job, ctx: &Ctx) -> (Result<usize, String>, Vec<Loc>, Vec<OpMsg>) {
        let (tx, rx) = std::sync::mpsc::channel();
        run(job, ctx.clone(), Arc::new(AtomicBool::new(false)), Sender { tx, wake: None });
        let msgs: Vec<OpMsg> = rx
            .try_iter()
            .filter_map(|m| match m {
                CloudMsg::Op(o) => Some(o),
                _ => None,
            })
            .collect();
        match msgs.last() {
            Some(OpMsg::Done { result, touched, .. }) => (result.clone(), touched.clone(), msgs),
            _ => panic!("no outcome"),
        }
    }

    fn names(a: &Account, loc: &Loc) -> Vec<String> {
        let mut v: Vec<String> = crate::cloud::list(&memory_drive(&a.id), loc).unwrap().into_iter().map(|i| i.name).collect();
        v.sort();
        v
    }

    #[test]
    fn copies_a_folder_between_two_drives_and_numbers_a_taken_name() {
        let a = drive("A");
        let b = drive("B");
        let op = memory_drive(&a.id);
        op.write("Trip/day1.jpg", vec![7u8; 3000]).unwrap();
        op.write("Trip/notes/plan.txt", b"go".to_vec()).unwrap();
        let src = End::Cloud(Loc::root(&a.id).join("Trip"));
        let dst = End::Cloud(Loc::root(&b.id));
        let (r, touched, _) = run_job(Job::Transfer { sources: vec![src.clone()], target: dst.clone(), mv: false }, vec![a.clone(), b.clone()]);
        assert_eq!(r, Ok(1));
        assert!(touched.contains(&Loc::root(&b.id)));
        assert_eq!(names(&b, &Loc::root(&b.id).join("Trip")), vec!["day1.jpg", "notes"]);
        assert_eq!(memory_drive(&b.id).read("Trip/notes/plan.txt").unwrap().to_vec(), b"go");
        // The source is untouched by a copy.
        assert_eq!(names(&a, &Loc::root(&a.id)), vec!["Trip"]);
        let (r, _, _) = run_job(Job::Transfer { sources: vec![src], target: dst, mv: false }, vec![a, b.clone()]);
        assert_eq!(r, Ok(1));
        assert_eq!(names(&b, &Loc::root(&b.id)), vec!["Trip", "Trip (2)"]);
    }

    #[test]
    fn moves_from_a_drive_to_a_local_folder_and_back() {
        let a = drive("A");
        memory_drive(&a.id).write("report.pdf", b"%PDF".to_vec()).unwrap();
        let dir = std::env::temp_dir().join(format!("lyre-cloud-ops-{}", new_account_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (r, _, msgs) = run_job(
            Job::Transfer { sources: vec![End::Cloud(Loc::root(&a.id).join("report.pdf"))], target: End::Local(dir.clone()), mv: true },
            vec![a.clone()],
        );
        assert_eq!(r, Ok(1));
        assert!(msgs.iter().any(|m| matches!(m, OpMsg::Progress { done: 1, .. })));
        assert_eq!(std::fs::read(dir.join("report.pdf")).unwrap(), b"%PDF");
        assert!(names(&a, &Loc::root(&a.id)).is_empty());
        let (r, _, _) = run_job(
            Job::Transfer { sources: vec![End::Local(dir.join("report.pdf"))], target: End::Cloud(Loc::root(&a.id)), mv: true },
            vec![a.clone()],
        );
        assert_eq!(r, Ok(1));
        assert!(!dir.join("report.pdf").exists());
        assert_eq!(names(&a, &Loc::root(&a.id)), vec!["report.pdf"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn renames_makes_folders_and_deletes() {
        let a = drive("A");
        memory_drive(&a.id).write("old.txt", b"x".to_vec()).unwrap();
        let root = Loc::root(&a.id);
        assert_eq!(run_job(Job::Rename { from: root.join("old.txt"), to: "new.txt".into() }, vec![a.clone()]).0, Ok(1));
        assert_eq!(names(&a, &root), vec!["new.txt"]);
        assert!(run_job(Job::Rename { from: root.join("new.txt"), to: "a/b".into() }, vec![a.clone()]).0.is_err());
        assert_eq!(run_job(Job::NewFolder { parent: root.clone(), name: "New folder".into() }, vec![a.clone()]).0, Ok(1));
        assert_eq!(run_job(Job::NewFolder { parent: root.clone(), name: "New folder".into() }, vec![a.clone()]).0, Ok(1));
        assert_eq!(names(&a, &root), vec!["New folder", "New folder (2)", "new.txt"]);
        let (r, touched, _) = run_job(Job::Delete { items: vec![root.join("new.txt"), root.join("New folder")] }, vec![a.clone()]);
        assert_eq!(r, Ok(2));
        assert_eq!(touched, vec![root.clone()]);
        assert_eq!(names(&a, &root), vec!["New folder (2)"]);
        assert!(run_job(Job::Delete { items: vec![root.clone()] }, vec![a]).0.is_err());
    }

    #[test]
    fn a_folder_cannot_be_copied_into_itself() {
        let a = drive("A");
        memory_drive(&a.id).write("P/x.txt", b"x".to_vec()).unwrap();
        let p = Loc::root(&a.id).join("P");
        let r = run_job(Job::Transfer { sources: vec![End::Cloud(p.clone())], target: End::Cloud(p.join("Q")), mv: false }, vec![a]).0;
        assert!(r.unwrap_err().contains("inside itself"));
    }

    /// Open a file through the cache: what it gave, how many bytes came
    /// down, and what it had to say.
    fn open_once(ctx: &Ctx, loc: &Loc) -> (Result<PathBuf, String>, u64, Option<String>) {
        let (tx, rx) = std::sync::mpsc::channel();
        run(Job::Open { loc: loc.clone() }, ctx.clone(), Arc::new(AtomicBool::new(false)), Sender { tx, wake: None });
        let (mut bytes, mut out) = (0, (Err("no outcome".to_string()), None));
        for m in rx.try_iter() {
            match m {
                CloudMsg::Op(OpMsg::Progress { bytes: b, .. }) => bytes = bytes.max(b),
                CloudMsg::Op(OpMsg::Done { result, downloaded, note, .. }) => {
                    out = (result.and_then(|_| downloaded.map(|(_, p)| p).ok_or("nothing to open".into())), note);
                }
                _ => {}
            }
        }
        (out.0, bytes, out.1)
    }

    /// A second open uses the kept copy; a change on the drive brings it down
    /// again; an edit made here goes up first and is never overwritten, and
    /// when both changed the drive's version is kept beside it.
    #[test]
    fn opens_from_the_cache_until_the_drive_changes() {
        let a = drive("A");
        let mem = memory_drive(&a.id);
        mem.write("Videos/clip.mp4", vec![1u8; 4000]).unwrap();
        let loc = Loc::root(&a.id).join("Videos/clip.mp4");
        let cache = std::env::temp_dir().join(format!("lyre-cloud-cache-{}", new_account_id()));
        let ctx = Ctx { accounts: vec![a.clone()], clients: Vec::new(), secrets: Arc::new(MemorySecrets::default()), cache: cache.clone() };

        let (path, bytes, _) = open_once(&ctx, &loc);
        let path = path.unwrap();
        assert_eq!(path, cache::copy_path(&cache, &loc));
        assert_eq!(bytes, 4000, "the first open downloads");
        let (again, bytes, _) = open_once(&ctx, &loc);
        assert_eq!((again.unwrap(), bytes), (path.clone(), 0), "the second open does not");

        mem.write("Videos/clip.mp4", vec![2u8; 5000]).unwrap();
        let (_, bytes, _) = open_once(&ctx, &loc);
        assert_eq!(bytes, 5000, "a change on the drive comes down");
        assert_eq!(std::fs::read(&path).unwrap(), vec![2u8; 5000]);

        // Edited here only: it goes up, and the copy stays as it is.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, b"cut here").unwrap();
        let (_, _, note) = open_once(&ctx, &loc);
        assert_eq!(note, None);
        assert_eq!(mem.read(&loc.path).unwrap().to_vec(), b"cut here");
        assert_eq!(std::fs::read(&path).unwrap(), b"cut here");
        assert_eq!(open_once(&ctx, &loc).1, 0, "after the upload the copy matches the drive");

        // Edited in both places: neither is lost.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, b"mine, longer").unwrap();
        mem.write("Videos/clip.mp4", b"theirs".to_vec()).unwrap();
        let (_, _, note) = open_once(&ctx, &loc);
        assert!(note.is_some_and(|n| n.contains("clip (cloud copy).mp4")));
        assert_eq!(mem.read("Videos/clip.mp4").unwrap().to_vec(), b"mine, longer");
        assert_eq!(mem.read("Videos/clip (cloud copy).mp4").unwrap().to_vec(), b"theirs");

        // A save noticed by the watcher does the same.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, b"saved in its app").unwrap();
        mem.write("Videos/clip.mp4", b"changed again there".to_vec()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        run(Job::Upload { from: path.clone(), to: loc.clone() }, ctx.clone(), Arc::new(AtomicBool::new(false)), Sender { tx, wake: None });
        assert!(rx.try_iter().any(|m| matches!(m, CloudMsg::Op(OpMsg::Done { note: Some(_), .. }))));
        assert_eq!(mem.read("Videos/clip.mp4").unwrap().to_vec(), b"saved in its app");
        assert_eq!(mem.read("Videos/clip (cloud copy) (2).mp4").unwrap().to_vec(), b"changed again there");

        // A rename moves the copy with the file; a delete drops it.
        let (result, _, _) = run_job_in(Job::Rename { from: Loc::root(&a.id).join("Videos"), to: "Films".into() }, &ctx);
        result.unwrap();
        let moved = Loc::root(&a.id).join("Films/clip.mp4");
        assert!(cache::copy_path(&cache, &moved).is_file() && !path.exists());
        assert_eq!(open_once(&ctx, &moved).1, 0, "the renamed file still opens from its copy");
        run_job_in(Job::Delete { items: vec![moved.clone()] }, &ctx).0.unwrap();
        assert!(!cache::copy_path(&cache, &moved).exists());
        assert!(cache::load(&cache, &a.id).files.is_empty());
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn a_stopped_job_says_so() {
        let a = drive("A");
        memory_drive(&a.id).write("big.bin", vec![0u8; 10]).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = Ctx { accounts: vec![a.clone()], clients: Vec::new(), secrets: Arc::new(MemorySecrets::default()), cache: std::env::temp_dir().join("lyre-cloud-ops-cache") };
        let dir = std::env::temp_dir().join(format!("lyre-cloud-stop-{}", new_account_id()));
        run(
            Job::Transfer { sources: vec![End::Cloud(Loc::root(&a.id).join("big.bin"))], target: End::Local(dir.clone()), mv: false },
            ctx,
            Arc::new(AtomicBool::new(true)),
            Sender { tx, wake: None },
        );
        let r = rx.try_iter().find_map(|m| match m {
            CloudMsg::Op(OpMsg::Done { result, .. }) => Some(result),
            _ => None,
        });
        assert_eq!(r, Some(Err(CANCELLED.to_string())));
        assert!(!dir.join("big.bin").exists());
    }
}
