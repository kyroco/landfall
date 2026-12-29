//! The FUSE mount that serves a checkout as the agent's folder and notes what each
//! run reads. File contents pass straight through the kernel to the checkout, so
//! only names, opens and listings come here.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{CString, OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirEntryExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fuser::{
    BackgroundSession, BackingId, Config, Errno, FileAttr, FileHandle, FileType, Filesystem,
    FopenFlags, Generation, INodeNo, InitFlags, KernelConfig, LockOwner, MountOption, OpenFlags,
    RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry,
    ReplyLseek, ReplyOpen, ReplyStatfs, ReplyWrite, Request, TimeOrNow, WriteFlags,
};
use landfall_core::Fault;

use crate::checkout;

/// Everything one run read inside the folder, as paths relative to the folder,
/// with `/` between names and the folder itself written as "".
#[derive(Default)]
pub struct Reads {
    /// Files it opened, links it read, and programs it started from the folder.
    pub opened: BTreeSet<String>,
    /// Folders it listed.
    pub listed: BTreeSet<String>,
    /// Paths it asked for that were not there.
    pub missing: BTreeSet<String>,
    /// Names it found there without opening them, such as with `test -f` or on the way to a path.
    pub looked: BTreeSet<String>,
    /// What each path the run changed held just before its first change, as a
    /// content id, or `None` when nothing was there.
    pub before: HashMap<String, Option<String>>,
    /// Names it had only looked at when a change from outside was noted in `before`.
    changed_unopened: BTreeSet<String>,
}

impl Reads {
    /// Whether a change to `path` now should note what it holds for this run:
    /// once the run has opened, listed or looked at it, or for the run's own
    /// change once it has asked for the name at all.
    fn wants_before(&self, path: &str, own: bool) -> bool {
        !self.before.contains_key(path)
            && (self.opened.contains(path)
                || self.listed.contains(path)
                || self.looked.contains(path)
                || own && self.missing.contains(path))
    }

    /// Notes what `path` held before a change, and whether the change came from
    /// outside the run to a name it had only looked at.
    fn note_before(&mut self, path: &str, content: Option<String>, own: bool) {
        if !own && !self.opened.contains(path) && !self.listed.contains(path) {
            self.changed_unopened.insert(path.to_owned());
        }
        self.before.insert(path.to_owned(), content);
    }

    /// Notes that the run changed `path` itself. A note taken from outside before
    /// is then what the run found, and stays when the run later reads its own bytes.
    fn own_change(&mut self, path: &str) {
        self.changed_unopened.remove(path);
    }

    /// Notes that the run opened or listed `path`. A change from outside to a
    /// name it had only looked at is what it reads now, so the name is named as
    /// it reads it (ADR-0010).
    fn read_now(&mut self, path: &str) {
        if self.changed_unopened.remove(path) {
            self.before.remove(path);
        }
    }
}

// Nothing outside the folder changes the checkout, so the kernel may keep what it was told.
const TTL: Duration = Duration::from_secs(24 * 60 * 60);
// The kernel keeps no name, so every look at one reaches the folder and is noted for the run that asked.
const NAME_TTL: Duration = Duration::ZERO;

/// Runs in progress, keyed by the session id each run's processes share.
#[derive(Default)]
struct Notes {
    active: HashMap<i32, Noted>,
    /// How many runs have started a process whose session id is not known yet.
    starting: usize,
    /// What sessions read while a run was starting, kept until its id is known.
    early: HashMap<i32, Noted>,
}

/// What one run has read so far.
#[derive(Default)]
struct Noted {
    reads: Reads,
    /// A name it read that is not text, which no input can hold.
    odd: Option<PathBuf>,
}

enum Kind {
    Opened,
    Listed,
    Missing,
    Looked,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic in one request leaves the tables whole, so the folder keeps working.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A served folder. Dropping it takes the folder down.
pub struct Served {
    session: BackgroundSession,
    runner: Runner,
}

/// What a run needs from a served folder, cheap to copy so a run holds no lock.
#[derive(Clone)]
pub struct Runner {
    notes: Arc<Mutex<Notes>>,
    folder: PathBuf,
}

impl Served {
    /// Serves the checkout at `checkout` as the folder at `folder`.
    pub fn start(checkout: &Path, folder: &Path) -> Result<Served, Fault> {
        let notes = Arc::new(Mutex::new(Notes::default()));
        let fs = Fs::new(checkout, notes.clone())?;
        let mut config = Config::default();
        config.mount_options = vec![
            MountOption::FSName("landfall".into()),
            MountOption::Subtype("landfall".into()),
            // The kernel checks permissions from the checkout's own modes, as it would for a plain folder.
            MountOption::DefaultPermissions,
            MountOption::RW,
            MountOption::Exec,
            MountOption::Suid,
            MountOption::Dev,
        ];
        config.n_threads = Some(4);
        config.clone_fd = true;
        let session = fuser::spawn_mount(fs, folder, &config).map_err(|e| {
            Fault(format!(
                "could not serve the folder at {}: {e}",
                folder.display()
            ))
        })?;
        Ok(Served {
            session,
            runner: Runner {
                notes,
                folder: folder.to_path_buf(),
            },
        })
    }

    pub fn clone_handle(&self) -> Runner {
        self.runner.clone()
    }

    /// Takes the folder down. The checkout behind it stays.
    pub fn stop(self) -> Result<(), Fault> {
        self.session
            .umount_and_join()
            .map_err(|e| Fault(format!("could not take the folder down: {e}")))
    }
}

impl Runner {
    pub fn run(&self, command: &mut Command) -> Result<(ExitStatus, Reads), Fault> {
        command.current_dir(&self.folder);
        // SAFETY: setsid is async-signal-safe and touches no memory of the parent.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        lock(&self.notes).starting += 1;
        let spawned = command.spawn();
        let mut child = {
            let mut notes = lock(&self.notes);
            notes.starting -= 1;
            let child = match spawned {
                Ok(child) => child,
                Err(e) => {
                    if notes.starting == 0 {
                        notes.early.clear();
                    }
                    return Err(Fault(format!("could not start the command: {e}")));
                }
            };
            // The child leads a new session, so its session id is its own process id.
            let session = child.id() as i32;
            let early = notes.early.remove(&session).unwrap_or_default();
            notes.active.insert(session, early);
            if notes.starting == 0 {
                notes.early.clear();
            }
            child
        };
        let session = child.id() as i32;
        let waited = child.wait();
        // A program the command left running holds its output open and reads on unnoted, so the run ends with it (ADR-0068).
        stop_session(session);
        let noted = lock(&self.notes)
            .active
            .remove(&session)
            .unwrap_or_default();
        let status = waited.map_err(|e| Fault(format!("could not wait for the command: {e}")))?;
        if let Some(odd) = noted.odd {
            return Err(Fault(format!(
                "the command read {}, a name that is not text, so what it read cannot be kept",
                odd.display()
            )));
        }
        Ok((status, noted.reads))
    }
}

/// The session id of process `pid`, read from the kernel's own table.
fn session_of(pid: u32) -> Option<i32> {
    stat_of(pid).map(|(_, session)| session)
}

/// The state letter and the session id of process `pid`, read from the kernel's own table.
fn stat_of(pid: u32) -> Option<(char, i32)> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    // The program name in brackets can hold spaces, so the fields are counted after its closing bracket.
    let end = stat.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(&stat[end + 1..]).ok()?;
    // After the name come the state, the parent, the process group, then the session.
    let mut fields = rest.split_whitespace();
    let state = fields.next()?.chars().next()?;
    Some((state, fields.nth(2)?.parse().ok()?))
}

/// Stops every process left in `session` and comes back once none is alive,
/// but for one that refuses the signal, such as a program that runs as another user.
fn stop_session(session: i32) {
    let mut refused = BTreeSet::new();
    loop {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return;
        };
        let left: Vec<i32> = entries
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .filter(|&pid| {
                // A process that has ended but is not yet reaped holds nothing open and reads nothing.
                matches!(stat_of(pid), Some((state, of)) if of == session && !matches!(state, 'Z' | 'X'))
            })
            .map(|pid| pid as i32)
            .filter(|pid| !refused.contains(pid))
            .collect();
        if left.is_empty() {
            return;
        }
        for pid in left {
            // SAFETY: kill only sends a signal; a process that already ended makes it fail harmlessly.
            let sent = unsafe { libc::kill(pid, libc::SIGKILL) };
            if sent < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) {
                refused.insert(pid);
            }
        }
        std::thread::yield_now();
    }
}

enum Handle {
    File {
        file: File,
        /// The inode it is open on, so the file stays reachable once its last name is gone.
        ino: u64,
        // Held so the kernel keeps reading and writing the checkout's file directly until the last close.
        _backing: Option<Arc<BackingId>>,
    },
    Dir(Vec<(u64, FileType, OsString)>),
}

enum Target {
    Name(PathBuf),
    Open(File),
}

impl Target {
    fn metadata(&self) -> io::Result<std::fs::Metadata> {
        match self {
            Target::Name(real) => std::fs::symlink_metadata(real),
            Target::Open(file) => file.metadata(),
        }
    }
}

#[derive(Default)]
struct Tables {
    /// Every name inside the folder of each inode the kernel knows, since a hard link gives a file more than one.
    paths: HashMap<u64, Vec<PathBuf>>,
    handles: HashMap<u64, Handle>,
    next_handle: u64,
    /// One backing file per inode, as the kernel allows no more.
    backing: HashMap<u64, Weak<BackingId>>,
}

struct Fs {
    checkout: PathBuf,
    /// The checkout's own inode number for its top folder, which FUSE calls 1.
    top: u64,
    /// The kind of id the repository gives content.
    hash: gix::hash::Kind,
    passthrough: bool,
    tables: Mutex<Tables>,
    notes: Arc<Mutex<Notes>>,
}

impl Fs {
    fn new(checkout: &Path, notes: Arc<Mutex<Notes>>) -> Result<Fs, Fault> {
        let hash = checkout::hash_of(checkout)?;
        let top = std::fs::metadata(checkout)
            .map_err(|e| Fault(format!("could not read {}: {e}", checkout.display())))?
            .ino();
        let mut tables = Tables::default();
        tables.paths.insert(INodeNo::ROOT.0, vec![PathBuf::new()]);
        Ok(Fs {
            checkout: checkout.to_path_buf(),
            top,
            hash,
            passthrough: false,
            tables: Mutex::new(tables),
            notes,
        })
    }

    /// The inode number FUSE uses for a file of the checkout: its own, but with
    /// the top folder and inode 1 swapped, since FUSE reserves 1 for the top.
    fn ino(&self, own: u64) -> u64 {
        if own == self.top {
            INodeNo::ROOT.0
        } else if own == INodeNo::ROOT.0 {
            self.top
        } else {
            own
        }
    }

    fn attr(&self, meta: &std::fs::Metadata) -> Result<FileAttr, Errno> {
        let mut attr = FileAttr::try_from(meta).map_err(|_| Errno::EIO)?;
        attr.ino = INodeNo(self.ino(meta.ino()));
        Ok(attr)
    }

    fn path(&self, ino: INodeNo) -> Result<PathBuf, Errno> {
        lock(&self.tables)
            .paths
            .get(&ino.0)
            .and_then(|names| names.first().cloned())
            .ok_or(Errno::ENOENT)
    }

    fn names(&self, ino: INodeNo) -> Vec<PathBuf> {
        lock(&self.tables)
            .paths
            .get(&ino.0)
            .cloned()
            .unwrap_or_default()
    }

    /// The inode `path` names now, taken before a change that may take that name away.
    fn named(&self, path: &Path) -> Option<u64> {
        let meta = std::fs::symlink_metadata(self.real(path)).ok()?;
        Some(self.ino(meta.ino()))
    }

    /// Forgets `path` as a name of `ino`, once the name is gone.
    fn forget(&self, ino: Option<u64>, path: &Path) {
        let Some(ino) = ino else {
            return;
        };
        let mut tables = lock(&self.tables);
        if let Some(names) = tables.paths.get_mut(&ino) {
            names.retain(|name| name != path);
            if names.is_empty() {
                tables.paths.remove(&ino);
            }
        }
    }

    fn child(&self, parent: INodeNo, name: &OsStr) -> Result<PathBuf, Errno> {
        Ok(self.path(parent)?.join(name))
    }

    fn real(&self, path: &Path) -> PathBuf {
        self.checkout.join(path)
    }

    /// Looks `path` up in the checkout and remembers it under its inode.
    fn entry(&self, path: PathBuf) -> Result<FileAttr, Errno> {
        let meta = std::fs::symlink_metadata(self.real(&path)).map_err(Errno::from)?;
        let attr = self.attr(&meta)?;
        let mut tables = lock(&self.tables);
        let names = tables.paths.entry(attr.ino.0).or_default();
        // A name changed outside the folder, as git in the checkout replaces its index, frees its
        // inode for the next new file or folder, so a name that names another inode now goes.
        names.retain(|name| {
            *name == path
                || std::fs::symlink_metadata(self.real(name))
                    .is_ok_and(|meta| self.ino(meta.ino()) == attr.ino.0)
        });
        if !names.contains(&path) {
            names.push(path);
        }
        Ok(attr)
    }

    fn note(&self, req: &Request, kind: Kind, path: &Path) {
        {
            let notes = lock(&self.notes);
            if notes.active.is_empty() && notes.starting == 0 {
                return;
            }
        }
        // Each run's processes share one session, so the asker's session says which run it belongs to.
        let Some(session) = session_of(req.pid()) else {
            return;
        };
        let mut notes = lock(&self.notes);
        let starting = notes.starting > 0;
        let noted = match notes.active.contains_key(&session) {
            true => notes.active.get_mut(&session),
            false if starting => Some(notes.early.entry(session).or_default()),
            false => None,
        };
        if let Some(noted) = noted {
            let Some(path) = path.to_str().map(str::to_owned) else {
                noted.odd = Some(path.to_path_buf());
                return;
            };
            let reads = &mut noted.reads;
            if matches!(kind, Kind::Opened | Kind::Listed) {
                reads.read_now(&path);
            }
            match kind {
                Kind::Opened => reads.opened.insert(path),
                Kind::Listed => reads.listed.insert(path),
                Kind::Missing => reads.missing.insert(path),
                Kind::Looked => reads.looked.insert(path),
            };
        }
    }

    /// Notes what `paths` hold now, just before a change to them, for every run
    /// that has read them and not noted them yet, so a run's inputs are named as
    /// it found them.
    fn before(&self, req: &Request, paths: &[PathBuf]) {
        {
            let notes = lock(&self.notes);
            if notes.active.is_empty() && notes.early.is_empty() {
                return;
            }
        }
        // The changer's session says which run, if any, is making the change itself.
        let changer = session_of(req.pid());
        if let Some(session) = changer {
            let mut notes = lock(&self.notes);
            let Notes { active, early, .. } = &mut *notes;
            if let Some(run) = active.get_mut(&session).or(early.get_mut(&session)) {
                // A folder here only holds a changed name, and its listing still shows what came from outside.
                let replaced = paths.iter().filter(|path| {
                    !paths
                        .iter()
                        .any(|other| other.parent() == Some(path.as_path()))
                });
                for path in replaced.filter_map(|path| path.to_str()) {
                    run.reads.own_change(path);
                }
            }
        }
        let wanted: BTreeSet<&str> = {
            let notes = lock(&self.notes);
            let runs: Vec<(&i32, &Noted)> = notes.active.iter().chain(notes.early.iter()).collect();
            paths
                .iter()
                .filter_map(|path| path.to_str())
                .filter(|path| {
                    runs.iter().any(|(session, run)| {
                        run.reads.wants_before(path, changer == Some(**session))
                    })
                })
                .collect()
        };
        for path in wanted {
            // A path that cannot be named now is named when the run ends, as any other read.
            let Ok(content) = checkout::content_as(self.hash, &self.checkout, path) else {
                continue;
            };
            let mut notes = lock(&self.notes);
            let Notes { active, early, .. } = &mut *notes;
            for (session, run) in active.iter_mut().chain(early.iter_mut()) {
                let own = changer == Some(*session);
                if run.reads.wants_before(path, own) {
                    run.reads.note_before(path, content.clone(), own);
                }
            }
        }
    }

    fn keep(&self, handle: Handle) -> u64 {
        let mut tables = lock(&self.tables);
        tables.next_handle += 1;
        let fh = tables.next_handle;
        tables.handles.insert(fh, handle);
        fh
    }

    fn with_file<T>(
        &self,
        fh: FileHandle,
        f: impl FnOnce(&File) -> io::Result<T>,
    ) -> Result<T, Errno> {
        let tables = lock(&self.tables);
        match tables.handles.get(&fh.0) {
            Some(Handle::File { file, .. }) => f(file).map_err(Errno::from),
            _ => Err(Errno::EBADF),
        }
    }

    /// Where to look at or change `ino`: by a name it has, or, once it has none,
    /// through a handle a program still holds open on it.
    fn target(&self, ino: INodeNo) -> Result<Target, Errno> {
        if let Ok(path) = self.path(ino) {
            return Ok(Target::Name(self.real(&path)));
        }
        lock(&self.tables)
            .handles
            .values()
            .find_map(|handle| match handle {
                Handle::File {
                    file, ino: open, ..
                } if *open == ino.0 => file.try_clone().ok(),
                _ => None,
            })
            .map(Target::Open)
            .ok_or(Errno::ENOENT)
    }

    /// A backing id for the checkout's file, shared by every open of the same inode.
    fn backing(
        &self,
        ino: u64,
        file: &File,
        make: impl FnOnce(&File) -> io::Result<BackingId>,
    ) -> Option<Arc<BackingId>> {
        if !self.passthrough {
            return None;
        }
        let mut tables = lock(&self.tables);
        if let Some(id) = tables.backing.get(&ino).and_then(Weak::upgrade) {
            return Some(id);
        }
        // Without the right to hand the kernel a file, reads and writes come through here instead.
        let id = Arc::new(make(file).ok()?);
        tables.backing.insert(ino, Arc::downgrade(&id));
        Some(id)
    }

    /// Makes the mode exactly what was asked, since this process's own umask also cut it.
    fn set_mode(&self, path: &Path, mode: u32) -> Result<(), Errno> {
        std::fs::set_permissions(
            self.real(path),
            std::fs::Permissions::from_mode(mode & 0o7777),
        )
        .map_err(Errno::from)
    }

    fn renamed(&self, from: &Path, to: &Path) {
        let mut tables = lock(&self.tables);
        for path in tables.paths.values_mut().flatten() {
            // Joining an empty rest would add a trailing slash, which makes a file look like a folder.
            match path.strip_prefix(from) {
                Ok(rest) if rest.as_os_str().is_empty() => *path = to.to_path_buf(),
                Ok(rest) => *path = to.join(rest),
                Err(_) => {}
            }
        }
    }
}

fn open_options(flags: i32) -> OpenOptions {
    let mut options = OpenOptions::new();
    match flags & libc::O_ACCMODE {
        libc::O_WRONLY => options.write(true),
        libc::O_RDWR => options.read(true).write(true),
        _ => options.read(true),
    };
    // The access mode is set above and creating is done by create, so only the other flags pass on.
    options
        .custom_flags(flags & !(libc::O_ACCMODE | libc::O_CREAT | libc::O_EXCL | libc::O_NOCTTY));
    options
}

fn c_path(path: &Path) -> Result<CString, Errno> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| Errno::EINVAL)
}

fn check(result: libc::c_int) -> Result<(), Errno> {
    if result < 0 {
        Err(Errno::from(io::Error::last_os_error()))
    } else {
        Ok(())
    }
}

fn timespec(time: Option<TimeOrNow>) -> libc::timespec {
    match time {
        None => libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT,
        },
        Some(TimeOrNow::Now) => libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_NOW,
        },
        Some(TimeOrNow::SpecificTime(time)) => {
            let (sec, nsec) = match time.duration_since(UNIX_EPOCH) {
                Ok(d) => (d.as_secs() as i64, d.subsec_nanos() as i64),
                Err(e) => {
                    let d = e.duration();
                    let nsec = d.subsec_nanos() as i64;
                    if nsec == 0 {
                        (-(d.as_secs() as i64), 0)
                    } else {
                        (-(d.as_secs() as i64) - 1, 1_000_000_000 - nsec)
                    }
                }
            };
            libc::timespec {
                tv_sec: sec,
                tv_nsec: nsec,
            }
        }
    }
}

/// A path and the folder that holds it, whose listing changes when the path comes or goes.
fn and_parent(path: &Path) -> [PathBuf; 2] {
    [
        path.to_path_buf(),
        path.parent().map(Path::to_path_buf).unwrap_or_default(),
    ]
}

fn kind_of(file_type: std::fs::FileType) -> FileType {
    FileType::from_std(file_type).unwrap_or(FileType::RegularFile)
}

impl Filesystem for Fs {
    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> io::Result<()> {
        // The checkout may itself sit on a stacked file system such as overlayfs, which counts as one level.
        self.passthrough = config.add_capabilities(InitFlags::FUSE_PASSTHROUGH).is_ok()
            && config.set_max_stack_depth(2).is_ok();
        Ok(())
    }

    fn lookup(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let path = match self.child(parent, name) {
            Ok(path) => path,
            Err(e) => return reply.error(e),
        };
        match self.entry(path.clone()) {
            Ok(attr) => {
                // Git's own folder is in every served folder and in no commit, so looking at it says nothing about the files.
                if !path.starts_with(".git") {
                    self.note(req, Kind::Looked, &path);
                }
                reply.entry_with_ttls(&TTL, &NAME_TTL, &attr, Generation(0))
            }
            Err(e) => {
                if e == Errno::ENOENT {
                    self.note(req, Kind::Missing, &path);
                }
                // An error is not kept by the kernel, so the next ask for a missing path comes here and is noted again.
                reply.error(e)
            }
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, fh: Option<FileHandle>, reply: ReplyAttr) {
        let meta = match fh.map(|fh| self.with_file(fh, |f| f.metadata())) {
            Some(Ok(meta)) => Ok(meta),
            _ => self
                .target(ino)
                .and_then(|t| t.metadata().map_err(Errno::from)),
        };
        match meta.and_then(|m| self.attr(&m)) {
            Ok(attr) => reply.attr(&TTL, &attr),
            Err(e) => reply.error(e),
        }
    }

    fn setattr(
        &self,
        req: &Request,
        ino: INodeNo,
        mode: Option<u32>,
        uid: Option<u32>,
        gid: Option<u32>,
        size: Option<u64>,
        atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<fuser::BsdFileFlags>,
        _kill_suid_gid: bool,
        reply: ReplyAttr,
    ) {
        if size.is_some() {
            self.before(req, &self.names(ino));
        }
        let result = (|| -> Result<FileAttr, Errno> {
            let target = self.target(ino)?;
            if let Some(mode) = mode {
                let mode = std::fs::Permissions::from_mode(mode & 0o7777);
                match &target {
                    Target::Name(real) => std::fs::set_permissions(real, mode),
                    Target::Open(file) => file.set_permissions(mode),
                }
                .map_err(Errno::from)?;
            }
            if uid.is_some() || gid.is_some() {
                match &target {
                    Target::Name(real) => std::os::unix::fs::lchown(real, uid, gid),
                    Target::Open(file) => std::os::unix::fs::fchown(file, uid, gid),
                }
                .map_err(Errno::from)?;
            }
            if let Some(size) = size {
                let through_handle = fh.map(|fh| self.with_file(fh, |f| f.set_len(size)));
                match (through_handle, &target) {
                    (Some(Ok(())), _) => {}
                    (_, Target::Name(real)) => OpenOptions::new()
                        .write(true)
                        .open(real)
                        .and_then(|f| f.set_len(size))
                        .map_err(Errno::from)?,
                    (_, Target::Open(file)) => file.set_len(size).map_err(Errno::from)?,
                }
            }
            if atime.is_some() || mtime.is_some() {
                let times = [timespec(atime), timespec(mtime)];
                match &target {
                    Target::Name(real) => {
                        let c = c_path(real)?;
                        // SAFETY: the path is a valid C string and the times array lives for the call.
                        check(unsafe {
                            libc::utimensat(
                                libc::AT_FDCWD,
                                c.as_ptr(),
                                times.as_ptr(),
                                libc::AT_SYMLINK_NOFOLLOW,
                            )
                        })?;
                    }
                    Target::Open(file) => {
                        // SAFETY: the file is open and the times array lives for the call.
                        check(unsafe { libc::futimens(file.as_raw_fd(), times.as_ptr()) })?;
                    }
                }
            }
            let meta = target.metadata().map_err(Errno::from)?;
            self.attr(&meta)
        })();
        match result {
            Ok(attr) => reply.attr(&TTL, &attr),
            Err(e) => reply.error(e),
        }
    }

    fn readlink(&self, req: &Request, ino: INodeNo, reply: ReplyData) {
        let path = match self.path(ino) {
            Ok(path) => path,
            Err(e) => return reply.error(e),
        };
        // A link's target is its content, so following a link reads it.
        self.note(req, Kind::Opened, &path);
        match std::fs::read_link(self.real(&path)) {
            Ok(target) => reply.data(target.as_os_str().as_bytes()),
            Err(e) => reply.error(Errno::from(e)),
        }
    }

    fn mknod(
        &self,
        req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        _umask: u32,
        rdev: u32,
        _owner: fuser::Owner,
        reply: ReplyEntry,
    ) {
        let result = (|| {
            let path = self.child(parent, name)?;
            self.before(req, &and_parent(&path));
            let c = c_path(&self.real(&path))?;
            // SAFETY: the path is a valid C string.
            check(unsafe { libc::mknod(c.as_ptr(), mode, rdev as libc::dev_t) })?;
            self.set_mode(&path, mode)?;
            self.entry(path)
        })();
        match result {
            Ok(attr) => reply.entry_with_ttls(&TTL, &NAME_TTL, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn mkdir(
        &self,
        req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        _umask: u32,
        _owner: fuser::Owner,
        reply: ReplyEntry,
    ) {
        let result = (|| {
            let path = self.child(parent, name)?;
            self.before(req, &and_parent(&path));
            std::fs::create_dir(self.real(&path)).map_err(Errno::from)?;
            self.set_mode(&path, mode)?;
            self.entry(path)
        })();
        match result {
            Ok(attr) => reply.entry_with_ttls(&TTL, &NAME_TTL, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn unlink(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        match self.child(parent, name).and_then(|p| {
            self.before(req, &and_parent(&p));
            let ino = self.named(&p);
            std::fs::remove_file(self.real(&p)).map_err(Errno::from)?;
            self.forget(ino, &p);
            Ok(())
        }) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn rmdir(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        match self.child(parent, name).and_then(|p| {
            self.before(req, &and_parent(&p));
            let ino = self.named(&p);
            std::fs::remove_dir(self.real(&p)).map_err(Errno::from)?;
            self.forget(ino, &p);
            Ok(())
        }) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn symlink(
        &self,
        req: &Request,
        parent: INodeNo,
        link_name: &OsStr,
        target: &Path,
        _owner: fuser::Owner,
        reply: ReplyEntry,
    ) {
        let result = (|| {
            let path = self.child(parent, link_name)?;
            self.before(req, &and_parent(&path));
            std::os::unix::fs::symlink(target, self.real(&path)).map_err(Errno::from)?;
            self.entry(path)
        })();
        match result {
            Ok(attr) => reply.entry_with_ttls(&TTL, &NAME_TTL, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn rename(
        &self,
        req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        flags: RenameFlags,
        _owner: Option<fuser::Owner>,
        reply: ReplyEmpty,
    ) {
        let result = (|| {
            let from = self.child(parent, name)?;
            let to = self.child(newparent, newname)?;
            self.before(req, &[and_parent(&from), and_parent(&to)].concat());
            let (c_from, c_to) = (c_path(&self.real(&from))?, c_path(&self.real(&to))?);
            let exchange = flags.bits() & libc::RENAME_EXCHANGE != 0;
            let replaced = self.named(&to);
            // Renaming onto another name of the same file changes nothing, so both names stay.
            let same = replaced.is_some() && replaced == self.named(&from);
            // SAFETY: both paths are valid C strings.
            check(unsafe {
                libc::renameat2(
                    libc::AT_FDCWD,
                    c_from.as_ptr(),
                    libc::AT_FDCWD,
                    c_to.as_ptr(),
                    flags.bits(),
                )
            })?;
            if exchange {
                let hold = PathBuf::from("\0landfall-exchange");
                self.renamed(&from, &hold);
                self.renamed(&to, &from);
                self.renamed(&hold, &to);
            } else if !same {
                // Whatever `to` named before is replaced, so that name of it goes.
                self.forget(replaced, &to);
                self.renamed(&from, &to);
            }
            Ok(())
        })();
        match result {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn link(
        &self,
        req: &Request,
        ino: INodeNo,
        newparent: INodeNo,
        newname: &OsStr,
        reply: ReplyEntry,
    ) {
        let result = (|| {
            let from = self.path(ino)?;
            let to = self.child(newparent, newname)?;
            self.before(req, &and_parent(&to));
            std::fs::hard_link(self.real(&from), self.real(&to)).map_err(Errno::from)?;
            self.entry(to)
        })();
        match result {
            Ok(attr) => reply.entry_with_ttls(&TTL, &NAME_TTL, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn open(
        &self,
        req: &Request,
        ino: INodeNo,
        flags: OpenFlags,
        _kill_suid_gid: bool,
        reply: ReplyOpen,
    ) {
        let path = match self.path(ino) {
            Ok(path) => path,
            Err(e) => return reply.error(e),
        };
        // The kernel says which file, not by which name, so every name it has counts as read.
        for name in self.names(ino) {
            self.note(req, Kind::Opened, &name);
        }
        // Opening to write can empty the file at once, so what it held is noted first.
        if flags.0 & libc::O_ACCMODE != libc::O_RDONLY || flags.0 & libc::O_TRUNC != 0 {
            self.before(req, &self.names(ino));
        }
        let file = match open_options(flags.0).open(self.real(&path)) {
            Ok(file) => file,
            Err(e) => return reply.error(Errno::from(e)),
        };
        match self.backing(ino.0, &file, |f| reply.open_backing(f)) {
            Some(id) => {
                let fh = self.keep(Handle::File {
                    file,
                    ino: ino.0,
                    _backing: Some(id.clone()),
                });
                reply.opened_passthrough(FileHandle(fh), FopenFlags::empty(), &id);
            }
            None => {
                let fh = self.keep(Handle::File {
                    file,
                    ino: ino.0,
                    _backing: None,
                });
                reply.opened(FileHandle(fh), FopenFlags::empty());
            }
        }
    }

    fn read(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let result = self.with_file(fh, |f| {
            let mut buf = vec![0; size as usize];
            let mut got = 0;
            while got < buf.len() {
                match f.read_at(&mut buf[got..], offset + got as u64)? {
                    0 => break,
                    n => got += n,
                }
            }
            buf.truncate(got);
            Ok(buf)
        });
        match result {
            Ok(data) => reply.data(&data),
            Err(e) => reply.error(e),
        }
    }

    fn write(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        // A file opened to append writes at its end whatever offset the kernel sends.
        let result = self.with_file(fh, |f| match flags.0 & libc::O_APPEND {
            0 => f.write_all_at(data, offset),
            _ => std::io::Write::write_all(&mut &*f, data),
        });
        match result {
            Ok(()) => reply.written(data.len() as u32),
            Err(e) => reply.error(e),
        }
    }

    fn flush(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _lock_owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        lock(&self.tables).handles.remove(&fh.0);
        reply.ok();
    }

    fn fsync(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        datasync: bool,
        reply: ReplyEmpty,
    ) {
        match self.with_file(fh, |f| {
            if datasync {
                f.sync_data()
            } else {
                f.sync_all()
            }
        }) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn opendir(&self, req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        let path = match self.path(ino) {
            Ok(path) => path,
            Err(e) => return reply.error(e),
        };
        self.note(req, Kind::Listed, &path);
        let real = self.real(&path);
        let listed = (|| -> io::Result<Vec<(u64, FileType, OsString)>> {
            let here = std::fs::metadata(&real)?.ino();
            let mut entries = vec![
                (self.ino(here), FileType::Directory, OsString::from(".")),
                (INodeNo::ROOT.0, FileType::Directory, OsString::from("..")),
            ];
            for entry in std::fs::read_dir(&real)? {
                let entry = entry?;
                entries.push((
                    self.ino(entry.ino()),
                    kind_of(entry.file_type()?),
                    entry.file_name(),
                ));
            }
            Ok(entries)
        })();
        match listed {
            Ok(entries) => {
                let fh = self.keep(Handle::Dir(entries));
                reply.opened(FileHandle(fh), FopenFlags::empty());
            }
            Err(e) => reply.error(Errno::from(e)),
        }
    }

    fn readdir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let tables = lock(&self.tables);
        let Some(Handle::Dir(entries)) = tables.handles.get(&fh.0) else {
            return reply.error(Errno::EBADF);
        };
        for (i, (ino, kind, name)) in entries.iter().enumerate().skip(offset as usize) {
            if reply.add(INodeNo(*ino), (i + 1) as u64, *kind, name) {
                break;
            }
        }
        reply.ok();
    }

    fn releasedir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        reply: ReplyEmpty,
    ) {
        lock(&self.tables).handles.remove(&fh.0);
        reply.ok();
    }

    fn fsyncdir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        let c = match c_path(&self.checkout) {
            Ok(c) => c,
            Err(e) => return reply.error(e),
        };
        // SAFETY: statvfs fills the zeroed struct and reads only the valid path.
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        match check(unsafe { libc::statvfs(c.as_ptr(), &mut st) }) {
            Ok(()) => reply.statfs(
                st.f_blocks,
                st.f_bfree,
                st.f_bavail,
                st.f_files,
                st.f_ffree,
                st.f_bsize as u32,
                st.f_namemax as u32,
                st.f_frsize as u32,
            ),
            Err(e) => reply.error(e),
        }
    }

    fn create(
        &self,
        req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        _umask: u32,
        flags: i32,
        _kill_suid_gid: bool,
        _owner: fuser::Owner,
        reply: ReplyCreate,
    ) {
        let path = match self.child(parent, name) {
            Ok(path) => path,
            Err(e) => return reply.error(e),
        };
        self.note(req, Kind::Opened, &path);
        self.before(req, &and_parent(&path));
        let mut options = open_options(flags);
        options.create(true).mode(mode & 0o7777);
        if flags & libc::O_EXCL != 0 {
            options.create_new(true);
        }
        let made = options
            .open(self.real(&path))
            .map_err(Errno::from)
            .and_then(|file| {
                file.set_permissions(std::fs::Permissions::from_mode(mode & 0o7777))
                    .map_err(Errno::from)?;
                let attr = self.entry(path.clone())?;
                Ok((file, attr))
            });
        let (file, attr) = match made {
            Ok(made) => made,
            Err(e) => return reply.error(e),
        };
        match self.backing(attr.ino.0, &file, |f| reply.open_backing(f)) {
            Some(id) => {
                let fh = self.keep(Handle::File {
                    file,
                    ino: attr.ino.0,
                    _backing: Some(id.clone()),
                });
                reply.created_passthrough(
                    // A created reply has one time for the name and its attributes, and the name must not be kept.
                    &NAME_TTL,
                    &attr,
                    Generation(0),
                    FileHandle(fh),
                    FopenFlags::empty(),
                    &id,
                );
            }
            None => {
                let fh = self.keep(Handle::File {
                    file,
                    ino: attr.ino.0,
                    _backing: None,
                });
                reply.created(
                    // A created reply has one time for the name and its attributes, and the name must not be kept.
                    &NAME_TTL,
                    &attr,
                    Generation(0),
                    FileHandle(fh),
                    FopenFlags::empty(),
                );
            }
        }
    }

    fn fallocate(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        length: u64,
        mode: i32,
        reply: ReplyEmpty,
    ) {
        let result = self.with_file(fh, |f| {
            use std::os::fd::AsRawFd;
            // SAFETY: the file descriptor is open for as long as the handle is held.
            match unsafe { libc::fallocate(f.as_raw_fd(), mode, offset as i64, length as i64) } {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        });
        match result {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        }
    }

    fn lseek(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: i64,
        whence: i32,
        reply: ReplyLseek,
    ) {
        let result = self.with_file(fh, |f| {
            use std::os::fd::AsRawFd;
            // SAFETY: the file descriptor is open for as long as the handle is held.
            match unsafe { libc::lseek(f.as_raw_fd(), offset, whence) } {
                n if n >= 0 => Ok(n),
                _ => Err(io::Error::last_os_error()),
            }
        });
        match result {
            Ok(n) => reply.offset(n),
            Err(e) => reply.error(e),
        }
    }
}
