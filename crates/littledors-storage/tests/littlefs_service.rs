//! LFS-6 WP-02/WP-03 host gates: the system VFS with the LITTLEFS.XSV root
//! (littlecore-littlefs server over a virtual NOR whose medium operations
//! yield once, so a mutation needs several polls and a read one).
//!
//! - VFS 1.0 reads answer synchronously in one inline poll, never CONTINUE.
//! - VFS 1.1 mutations are submitted and polled; completions are owned,
//!   answered once, and stale afterwards.
//! - Several tokens multiplex one server file with independent positions.
//! - Arena exit orphans a pending mutation and closes its handle.
//! - The RAM auxiliary volume is untouched by the routing.
//!
//! Needs `LFS3C1_FIXTURES` (the C-formatted seed image and its program
//! history, built by the littlecore-littlefs gate), like the core suites.

use core::cell::RefCell;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use littledors_storage::lfs_core::streaming::rw::{AsyncNor, VirtualNor, Workspace};
use littledors_storage::lfs_core::streaming::{Geometry, ReadDevice};
use littledors_storage::lfs_embassy::exchange::Exchange;
use littledors_storage::lfs_embassy::server::serve;
use littledors_storage::littlefs::{CORE, Channel, Driver, Mode, Op, Service};
use littledors_storage::{
    Error, MountPoint, Mutation, OPEN_CREATE, OPEN_EXCLUSIVE, OPEN_READ, OPEN_TRUNCATE, OPEN_WRITE,
    RamVolume, Vfs, VfsError,
};

const PAGE: usize = 256;
const BLOCK: usize = 4096;
const BLOCKS: usize = 320;

thread_local! {
    /// Every later program fails (the server runs on the test's thread).
    static FAIL: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

#[derive(Clone)]
struct Nor {
    image: Vec<u8>,
    history: Vec<u8>,
}

impl ReadDevice for Nor {
    type Error = ();
    fn read(&mut self, block: u32, offset: u32, output: &mut [u8]) -> Result<(), ()> {
        let base = block as usize * BLOCK + offset as usize;
        output.copy_from_slice(&self.image[base..base + output.len()]);
        Ok(())
    }
}

impl VirtualNor for Nor {
    fn has_complete_c_v2_11_3_history(&self) -> bool {
        self.history.len() == BLOCKS * (BLOCK / PAGE) && self.image.len() == BLOCKS * BLOCK
    }
    fn geometry(&self) -> Geometry {
        Geometry {
            block_size: BLOCK as u32,
            block_count: BLOCKS as u32,
        }
    }
    fn program_size(&self) -> u32 {
        PAGE as u32
    }
    fn page_was_attempted(&mut self, block: u32, offset: u32) -> Result<bool, ()> {
        Ok(self.history[block as usize * (BLOCK / PAGE) + offset as usize / PAGE] != 0)
    }
    fn program(&mut self, block: u32, offset: u32, page: &[u8; PAGE]) -> Result<(), ()> {
        if FAIL.get() {
            return Err(());
        }
        let history = &mut self.history[block as usize * (BLOCK / PAGE) + offset as usize / PAGE];
        assert_eq!(*history, 0, "duplicate program attempt");
        *history = 1;
        let start = block as usize * BLOCK + offset as usize;
        for (out, byte) in self.image[start..start + PAGE].iter_mut().zip(page) {
            assert_eq!(*out & byte, *byte, "program needs erase");
            *out &= byte;
        }
        Ok(())
    }
    fn erase(&mut self, block: u32) -> Result<(), ()> {
        let start = block as usize * BLOCK;
        self.image[start..start + BLOCK].fill(0xff);
        let start = block as usize * (BLOCK / PAGE);
        self.history[start..start + BLOCK / PAGE].fill(0);
        Ok(())
    }
    fn barrier(&mut self) -> Result<(), ()> {
        Ok(())
    }
}

struct YieldOnce(bool);

impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// Medium operations take one extra poll, like an awaited flash window. A
/// barrier waits only for an effect since the last barrier: like the
/// product adapter (`Arbitrated::barrier`), a clean barrier is immediate.
struct Pend(Nor, bool);

impl ReadDevice for Pend {
    type Error = ();
    fn read(&mut self, block: u32, offset: u32, output: &mut [u8]) -> Result<(), ()> {
        self.0.read(block, offset, output)
    }
}

impl AsyncNor for Pend {
    fn has_complete_c_v2_11_3_history(&self) -> bool {
        VirtualNor::has_complete_c_v2_11_3_history(&self.0)
    }
    fn geometry(&self) -> Geometry {
        VirtualNor::geometry(&self.0)
    }
    fn program_size(&self) -> u32 {
        PAGE as u32
    }
    fn page_was_attempted(&mut self, block: u32, offset: u32) -> Result<bool, ()> {
        VirtualNor::page_was_attempted(&mut self.0, block, offset)
    }
    async fn program(&mut self, block: u32, offset: u32, page: &[u8; PAGE]) -> Result<(), ()> {
        YieldOnce(false).await;
        self.1 = true;
        VirtualNor::program(&mut self.0, block, offset, page)
    }
    async fn erase(&mut self, block: u32) -> Result<(), ()> {
        YieldOnce(false).await;
        self.1 = true;
        VirtualNor::erase(&mut self.0, block)
    }
    async fn barrier(&mut self) -> Result<(), ()> {
        if core::mem::take(&mut self.1) {
            YieldOnce(false).await;
        }
        VirtualNor::barrier(&mut self.0)
    }
    async fn checkpoint(&mut self) {
        YieldOnce(false).await
    }
}

type Task = Pin<Box<dyn Future<Output = Pend>>>;

/// The board's filesystem task, polled by hand: `drive` is one poll.
struct Host {
    task: RefCell<Option<Task>>,
    polls: core::cell::Cell<usize>,
}

impl Driver for &'static Host {
    fn drive(&self) {
        let mut task = self.task.borrow_mut();
        if let Some(future) = task.as_mut() {
            self.polls.set(self.polls.get() + 1);
            if future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_ready()
            {
                *task = None;
            }
        }
    }
}

type Svc = Service<'static, NoopRawMutex, &'static Host>;

fn fixtures() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("LFS3C1_FIXTURES").expect("LFS3C1_FIXTURES"))
}

fn start() -> (&'static Host, &'static Svc) {
    let dir = fixtures();
    let nor = Nor {
        image: std::fs::read(dir.join("seed-c1.img")).unwrap(),
        history: std::fs::read(dir.join("seed-c1.history")).unwrap(),
    };
    let exchange: &'static Channel<NoopRawMutex> = Box::leak(Box::new(Exchange::new()));
    let workspace: &'static mut Workspace = Box::leak(Box::new(Workspace::new()));
    let host: &'static Host = Box::leak(Box::new(Host {
        task: RefCell::new(None),
        polls: core::cell::Cell::new(0),
    }));
    *host.task.borrow_mut() = Some(Box::pin(serve::<_, _, 128, 512, 512>(
        Pend(nor, false),
        workspace,
        exchange,
    )));
    // The first poll mounts (synchronous validation) and waits for requests.
    host.drive();
    let service: &'static Svc = Box::leak(Box::new(Service::new(exchange, host)));
    (host, service)
}

/// The board task's share of the work: drive until the completion answers.
fn finish(
    host: &Host,
    vfs: &mut Vfs<'_>,
    owner: u32,
    completion: u32,
    out: &mut [u8],
) -> Result<usize, VfsError> {
    let host: &'static Host = unsafe { &*(host as *const Host) };
    for _ in 0..10_000 {
        if let Some(value) = vfs.poll(owner, completion, out)? {
            return Ok(value);
        }
        host.drive();
    }
    panic!("request never finished");
}

fn lifecycle(host: &'static Host, service: &Svc, op: Op) {
    let completion = service.submit(CORE, op, &[], &[]).unwrap();
    loop {
        if let Some(finished) = service.poll(CORE, completion).unwrap() {
            finished.result.unwrap();
            break;
        }
        host.drive();
    }
    service.status().unwrap();
}

fn read_all(vfs: &mut Vfs<'_>, owner: u32, path: &str) -> Vec<u8> {
    let id = vfs.open_owned(owner, path).unwrap();
    let mut out = Vec::new();
    let mut chunk = [0; 100];
    loop {
        let n = vfs.read(id, &mut chunk).unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
    }
    vfs.close(id).unwrap();
    out
}

#[test]
#[ignore = "needs LFS3C1_FIXTURES"]
fn vfs10_reads_are_synchronous_and_mutations_need_a_grant() {
    let (host, service) = start();
    let mut vfs = Vfs::new();
    vfs.mount_service(service).unwrap();
    assert_eq!(service.mode(), Mode::ReadOnly);
    assert_eq!(vfs.service_state(), Some((0, Mode::ReadOnly)));

    // 1.0 reads: one inline poll each, an answer every time (never pending).
    let before = host.polls.get();
    let root = vfs.stat("/").unwrap();
    assert_eq!(root.ty, littledors_storage::FileType::Dir);
    let mut names = Vec::new();
    vfs.read_dir("/", |entry| names.push(entry.name)).unwrap();
    assert!(names.iter().any(|name| name == "a"), "{names:?}");
    let a = vfs.stat("/a").unwrap();
    assert_eq!(read_all(&mut vfs, 1, "/a").len(), a.size as usize);
    assert!(host.polls.get() > before);
    assert!(!vfs.path_writable("/a"));
    // XLINK (D9) reads at explicit offsets through the same root, and gets
    // no block count (its session opens without the geometry capability).
    let whole = read_all(&mut vfs, 1, "/a");
    let mut tail = vec![0; whole.len()];
    let n = vfs.read_at("/a", 1, &mut tail).unwrap();
    assert_eq!(&tail[..n], &whole[1..]);
    assert_eq!(
        vfs.used_blocks(),
        Err(VfsError::Filesystem(Error::Unsupported))
    );

    // Mutations before the grant: READ_ONLY at submission.
    assert_eq!(
        vfs.submit(1, Mutation::Mkdir { path: "/n" }),
        Err(VfsError::ReadOnly)
    );
    assert_eq!(
        vfs.submit(
            1,
            Mutation::OpenEx {
                flags: OPEN_WRITE | OPEN_CREATE,
                path: "/n"
            }
        ),
        Err(VfsError::ReadOnly)
    );
    // A read-only OPEN_EX is allowed.
    let c = vfs
        .submit(
            1,
            Mutation::OpenEx {
                flags: OPEN_READ,
                path: "/a",
            },
        )
        .unwrap();
    let mut token = [0; 8];
    assert_eq!(finish(host, &mut vfs, 1, c, &mut token), Ok(8));
    let token = u64::from_le_bytes(token);
    let id = vfs.owned_file(1, token).unwrap();
    vfs.close(id).unwrap();

    lifecycle(host, service, Op::GrantWrite);
    assert_eq!(service.mode(), Mode::Write);
    assert!(vfs.path_writable("/a"));
}

#[test]
#[ignore = "needs LFS3C1_FIXTURES"]
fn new_file_publication_keeps_destination_and_serializes_competing_writes() {
    let (host, service) = start();
    let mut vfs = Vfs::new();
    vfs.mount_service(service).unwrap();
    lifecycle(host, service, Op::GrantWrite);
    let c = vfs.submit(1, Mutation::Mkdir { path: "/data" }).unwrap();
    finish(host, &mut vfs, 1, c, &mut []).unwrap();

    let temporary = "/data/.usbfile-stage";
    let published = "/data/file";
    let c = vfs.submit(1, Mutation::OpenEx {
        flags: OPEN_CREATE | OPEN_WRITE | OPEN_EXCLUSIVE, path: temporary,
    }).unwrap();
    let mut reply = [0; 8];
    assert_eq!(finish(host, &mut vfs, 1, c, &mut reply), Ok(8));
    let token = u64::from_le_bytes(reply);
    let first = [0x7b; 512];
    let last = b"last";
    for bytes in [first.as_slice(), last] {
        let c = vfs.submit(1, Mutation::Write { token, data: bytes }).unwrap();
        assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(bytes.len()));
    }
    let mutation = Mutation::RenameNoReplace { old: temporary, new: published };
    assert_eq!(vfs.submit(1, mutation), Err(VfsError::Busy));
    let c = vfs.submit(1, Mutation::Sync { token }).unwrap();
    assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(0));
    let writer = vfs.owned_file(1, token).unwrap();
    vfs.close(writer).unwrap();
    let expected = [first.as_slice(), last].concat();
    assert_eq!(read_all(&mut vfs, 1, temporary), expected);

    let c = vfs.submit(1, mutation).unwrap();
    assert_eq!(vfs.submit(2, Mutation::OpenEx {
        flags: OPEN_CREATE | OPEN_WRITE, path: published,
    }), Err(VfsError::Busy));
    assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(0));
    assert_eq!(vfs.poll(1, c, &mut []), Err(VfsError::Stale));
    assert_eq!(read_all(&mut vfs, 2, published), expected);
    assert_eq!(vfs.stat(temporary), Err(VfsError::Filesystem(Error::NotFound)));

    let c = vfs.submit(2, Mutation::OpenEx {
        flags: OPEN_CREATE | OPEN_WRITE | OPEN_EXCLUSIVE, path: temporary,
    }).unwrap();
    finish(host, &mut vfs, 2, c, &mut reply).unwrap();
    let retry = vfs.owned_file(2, u64::from_le_bytes(reply)).unwrap();
    vfs.close(retry).unwrap();
    assert_eq!(vfs.submit(2, mutation), Err(VfsError::Filesystem(Error::AlreadyExists)));
    assert_eq!(read_all(&mut vfs, 1, published), expected);
    assert_eq!(vfs.stat(temporary).unwrap().size, 0);

    // A failed first program during publication leaves the original name
    // recoverable. This injects an I/O error, not an arbitrary power cut.
    let unfinished = "/data/uncommitted";
    FAIL.set(true);
    let c = vfs.submit(2, Mutation::RenameNoReplace { old: temporary, new: unfinished }).unwrap();
    let result = finish(host, &mut vfs, 2, c, &mut []);
    FAIL.set(false);
    assert!(result.is_err());
    assert_eq!(vfs.stat(unfinished), Err(VfsError::Filesystem(Error::NotFound)));
    assert_eq!(vfs.stat(temporary).unwrap().size, 0);
    let mut recovered = vec![0; expected.len()];
    let mut result = Err(VfsError::Busy);
    for _ in 0..32 {
        host.drive();
        result = vfs.read_at(published, 0, &mut recovered);
        if result != Err(VfsError::Busy) {
            break;
        }
    }
    assert_eq!(result, Ok(expected.len()));
    assert_eq!(recovered, expected);
}

#[test]
#[ignore = "needs LFS3C1_FIXTURES"]
fn vfs11_mutations_complete_through_poll_and_tokens_multiplex() {
    let (host, service) = start();
    let mut vfs = Vfs::new();
    vfs.mount_service(service).unwrap();
    lifecycle(host, service, Op::GrantWrite);

    // MKDIR: submitted, pending until the task runs, answered once.
    let c = vfs.submit(1, Mutation::Mkdir { path: "/lfs6" }).unwrap();
    assert!(vfs.mutation_pending());
    assert_eq!(vfs.poll(1, c, &mut []), Ok(None));
    // One mutation at a time; a 1.0 read waits (BUSY, never CONTINUE).
    assert_eq!(
        vfs.submit(1, Mutation::Mkdir { path: "/other" }),
        Err(VfsError::Busy)
    );
    assert_eq!(vfs.stat("/a").map(|_| ()), Err(VfsError::Busy));
    // Another arena cannot read this completion.
    assert_eq!(vfs.poll(2, c, &mut []), Err(VfsError::Stale));
    assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(0));
    assert_eq!(vfs.poll(1, c, &mut []), Err(VfsError::Stale));
    assert!(!vfs.mutation_pending());

    // OPEN_EX create (empty file, D6), then a second token on the same file.
    let c = vfs
        .submit(
            1,
            Mutation::OpenEx {
                flags: OPEN_WRITE | OPEN_CREATE,
                path: "/lfs6/f",
            },
        )
        .unwrap();
    let mut out = [0; 8];
    finish(host, &mut vfs, 1, c, &mut out).unwrap();
    let writer = u64::from_le_bytes(out);
    let c = vfs
        .submit(
            1,
            Mutation::OpenEx {
                flags: OPEN_READ,
                path: "/lfs6/f",
            },
        )
        .unwrap();
    finish(host, &mut vfs, 1, c, &mut out).unwrap();
    let reader = u64::from_le_bytes(out);
    assert_ne!(writer, reader);
    let c = vfs
        .submit(
            1,
            Mutation::OpenEx {
                flags: OPEN_CREATE | OPEN_EXCLUSIVE | OPEN_WRITE,
                path: "/lfs6/f",
            },
        )
        .unwrap();
    assert_eq!(
        finish(host, &mut vfs, 1, c, &mut out),
        Err(VfsError::Filesystem(Error::AlreadyExists))
    );

    // WRITE through the writer token; the reader's position stays at 0.
    let c = vfs
        .submit(
            1,
            Mutation::Write {
                token: writer,
                data: b"hello, world",
            },
        )
        .unwrap();
    assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(12));
    let reader_id = vfs.owned_file(1, reader).unwrap();
    let mut buffer = [0; 5];
    assert_eq!(vfs.read(reader_id, &mut buffer), Ok(5));
    assert_eq!(&buffer, b"hello");
    // The writer continues at its own position (12).
    let c = vfs
        .submit(
            1,
            Mutation::Write {
                token: writer,
                data: b"!",
            },
        )
        .unwrap();
    assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(1));
    let mut rest = [0; 16];
    assert_eq!(vfs.read(reader_id, &mut rest), Ok(8));
    assert_eq!(&rest[..8], b", world!");
    // A read-only token cannot write.
    assert_eq!(
        vfs.submit(
            1,
            Mutation::Write {
                token: reader,
                data: b"x"
            }
        ),
        Err(VfsError::ReadOnly)
    );
    // Another arena's token is not usable.
    assert_eq!(
        vfs.submit(2, Mutation::Sync { token: writer }),
        Err(VfsError::InvalidHandle)
    );
    let c = vfs.submit(1, Mutation::Sync { token: writer }).unwrap();
    assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(0));
    let c = vfs
        .submit(
            1,
            Mutation::Truncate {
                token: writer,
                size: 5,
            },
        )
        .unwrap();
    assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(0));
    assert_eq!(vfs.file_size(reader_id), Ok(5));

    // An open file cannot be renamed or removed (tokens are path-bound).
    assert_eq!(
        vfs.submit(1, Mutation::Remove { path: "/lfs6/f" }),
        Err(VfsError::Busy)
    );
    vfs.close(reader_id).unwrap();
    let writer_id = vfs.owned_file(1, writer).unwrap();
    vfs.close(writer_id).unwrap();
    assert_eq!(read_all(&mut vfs, 3, "/lfs6/f"), b"hello");

    let c = vfs
        .submit(
            1,
            Mutation::Rename {
                old: "/lfs6/f",
                new: "/lfs6/g",
            },
        )
        .unwrap();
    assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(0));
    assert_eq!(read_all(&mut vfs, 3, "/lfs6/g"), b"hello");
    let c = vfs.submit(1, Mutation::Remove { path: "/lfs6" }).unwrap();
    assert_eq!(
        finish(host, &mut vfs, 1, c, &mut []),
        Err(VfsError::Filesystem(Error::NotEmpty))
    );
    // Truncate on open empties an existing file.
    let c = vfs
        .submit(
            1,
            Mutation::OpenEx {
                flags: OPEN_WRITE | OPEN_TRUNCATE,
                path: "/lfs6/g",
            },
        )
        .unwrap();
    finish(host, &mut vfs, 1, c, &mut out).unwrap();
    let id = vfs.owned_file(1, u64::from_le_bytes(out)).unwrap();
    assert_eq!(vfs.file_size(id), Ok(0));
    vfs.close(id).unwrap();
    let c = vfs.submit(1, Mutation::Remove { path: "/lfs6/g" }).unwrap();
    assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(0));
    let c = vfs.submit(1, Mutation::Remove { path: "/lfs6" }).unwrap();
    assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(0));
    assert_eq!(
        vfs.stat("/lfs6").map(|_| ()),
        Err(VfsError::Filesystem(Error::NotFound))
    );
}

#[test]
#[ignore = "needs LFS3C1_FIXTURES"]
fn arena_exit_orphans_a_pending_open_and_frees_the_handle() {
    let (host, service) = start();
    let mut vfs = Vfs::new();
    vfs.mount_service(service).unwrap();
    lifecycle(host, service, Op::GrantWrite);

    // Arena 7 opens with create and dies before polling.
    let c = vfs
        .submit(
            7,
            Mutation::OpenEx {
                flags: OPEN_WRITE | OPEN_CREATE,
                path: "/orphan",
            },
        )
        .unwrap();
    vfs.release_owner(7);
    assert!(!vfs.mutation_pending());
    assert_eq!(vfs.poll(7, c, &mut [0; 8]), Err(VfsError::Stale));
    // The server finishes the request; the reaped handle is closed.
    for _ in 0..1000 {
        host.drive();
        if !service.busy() {
            break;
        }
        service.service();
    }
    for _ in 0..8 {
        service.service();
        host.drive();
    }
    assert!(!service.busy());
    // All four server handles are free again: four opens succeed.
    let mut tokens = Vec::new();
    for _ in 0..4 {
        let c = vfs
            .submit(
                1,
                Mutation::OpenEx {
                    flags: OPEN_READ,
                    path: "/orphan",
                },
            )
            .unwrap();
        let mut out = [0; 8];
        finish(host, &mut vfs, 1, c, &mut out).unwrap();
        tokens.push(u64::from_le_bytes(out));
    }
    // The fifth hits the Core's four-entry table.
    assert_eq!(
        vfs.submit(
            1,
            Mutation::OpenEx {
                flags: OPEN_READ,
                path: "/orphan"
            }
        ),
        Err(VfsError::TooManyOpenFiles)
    );
    vfs.release_owner(1);
    for _ in 0..8 {
        service.service();
        host.drive();
    }
    assert!(!service.busy());
    assert_eq!(read_all(&mut vfs, 2, "/orphan"), b"");
}

#[test]
#[ignore = "needs LFS3C1_FIXTURES"]
fn auxiliary_volumes_stay_read_only_and_routed() {
    let (host, service) = start();
    let files = [("sample", b"data".as_slice())];
    let ram = RamVolume::new(&files).unwrap();
    let mut vfs = Vfs::new();
    vfs.mount_service(service).unwrap();
    vfs.mount_owned_volume(3, MountPoint::Ram, &ram).unwrap();
    lifecycle(host, service, Op::GrantWrite);
    assert_eq!(read_all(&mut vfs, 1, "/ram/sample"), b"data");
    assert!(!vfs.path_writable("/ram/sample"));
    assert_eq!(
        vfs.submit(1, Mutation::Mkdir { path: "/ram/x" }),
        Err(VfsError::ReadOnly)
    );
    assert_eq!(
        vfs.submit(
            1,
            Mutation::OpenEx {
                flags: OPEN_WRITE | OPEN_CREATE,
                path: "/ram/y"
            }
        ),
        Err(VfsError::ReadOnly)
    );
    // A double root mount is refused (D8).
    assert_eq!(vfs.mount_service(service), Err(VfsError::AlreadyMounted));
}

#[test]
#[ignore = "needs LFS3C1_FIXTURES"]
fn device_error_remounts_read_only_and_stales_old_tokens() {
    let (host, service) = start();
    let mut vfs = Vfs::new();
    vfs.mount_service(service).unwrap();
    lifecycle(host, service, Op::GrantWrite);
    let c = vfs
        .submit(
            1,
            Mutation::OpenEx {
                flags: OPEN_WRITE | OPEN_CREATE,
                path: "/p",
            },
        )
        .unwrap();
    let mut out = [0; 8];
    finish(host, &mut vfs, 1, c, &mut out).unwrap();
    let token = u64::from_le_bytes(out);
    assert_eq!(vfs.service_state(), Some((0, Mode::Write)));

    FAIL.set(true);
    let c = vfs
        .submit(
            1,
            Mutation::Write {
                token,
                data: &[7; 300],
            },
        )
        .unwrap();
    // The medium error poisons the volume: the server remounts read-only.
    let error = finish(host, &mut vfs, 1, c, &mut []).unwrap_err();
    assert_eq!(error, VfsError::Filesystem(Error::Io));
    FAIL.set(false);
    assert_eq!(vfs.service_state(), Some((1, Mode::ReadOnly)));
    // The old token is stale for reads and mutations; mutations need a new
    // grant.
    let id = vfs.owned_file(1, token).unwrap();
    assert_eq!(vfs.read(id, &mut [0; 4]), Err(VfsError::Stale));
    assert_eq!(
        vfs.submit(1, Mutation::Sync { token }),
        Err(VfsError::Stale)
    );
    assert_eq!(
        vfs.submit(1, Mutation::Mkdir { path: "/q" }),
        Err(VfsError::ReadOnly)
    );
    vfs.close(id).unwrap();
    // Reads work on the remounted volume, and a new grant restores writes.
    vfs.stat("/a").unwrap();
    lifecycle(host, service, Op::GrantWrite);
    let c = vfs.submit(1, Mutation::Mkdir { path: "/q" }).unwrap();
    assert_eq!(finish(host, &mut vfs, 1, c, &mut []), Ok(0));
}
