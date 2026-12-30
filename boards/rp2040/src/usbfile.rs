//! Core-owned CDC transport and local admission for USBFILE.XSV.
use core::cell::RefCell;
use critical_section::Mutex;
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use littledors_runtime::{Loaded, boot::service_id};
use littledors_sdk::{INVALID, usbfile as ipc};

use crate::{Cdc, native_services::call_slot, usb_device::Link};

pub const ID: u32 = service_id("usbfile.xsv");
#[cfg(feature = "usbfile-on-demand")]
pub const PATH: &str = "/sys/usbfile.xsv";
#[cfg(feature = "usbfile-qualification")]
pub mod qualification;
#[cfg(feature = "stage1-upload")]
pub(crate) mod upload;
const IDLE: Duration = Duration::from_secs(15);
const ADMISSION: Duration = Duration::from_secs(60);
const IO_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Access {
    revision: u32,
    until: Option<Instant>,
    writable: bool,
}

static ACCESS: Mutex<RefCell<Access>> = Mutex::new(RefCell::new(Access {
    revision: 0,
    until: None,
    writable: false,
}));

pub fn local_command(
    source: Source,
    line: &str,
    out: &mut crate::target_shell::Output<'_>,
) -> bool {
    use core::fmt::Write;
    let mut fields = line.split_ascii_whitespace();
    if !fields
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("USBFILE"))
    {
        return false;
    }
    let action = fields.next().unwrap_or("");
    let writable = cfg!(feature = "stage1-upload") && action.eq_ignore_ascii_case("RW");
    let help = if cfg!(feature = "stage1-upload") {
        "USBFILE RO | RW | OFF | STATUS\r\n"
    } else {
        "USBFILE RO | OFF | STATUS\r\n"
    };
    let response = if fields.next().is_some() {
        help
    } else if action.eq_ignore_ascii_case("STATUS") {
        source.status()
    } else if action.eq_ignore_ascii_case("OFF") || action.eq_ignore_ascii_case("RO") || writable {
        let enabled = writable || action.eq_ignore_ascii_case("RO");
        #[cfg(feature = "stage1-upload")]
        if writable && !crate::storage::with(|vfs| Ok(vfs.sd_writable())).unwrap_or(false) {
            let _ = out.write_str("USBFILE SD write unavailable\r\n");
            return true;
        }
        if enabled && !source.can_arm() {
            let _ = out.write_str(source.status());
            return true;
        }
        let armed = critical_section::with(|cs| {
            let mut access = ACCESS.borrow_ref_mut(cs);
            let Some(revision) = access.revision.checked_add(1) else {
                return false;
            };
            access.revision = revision;
            access.until = enabled.then(|| Instant::now() + ADMISSION);
            access.writable = writable;
            true
        });
        if !armed {
            "USBFILE unavailable until reboot\r\n"
        } else if writable {
            "USBFILE SD write permission for one connection (60 s)\r\n"
        } else if enabled {
            "USBFILE read-only permission for one connection (60 s)\r\n"
        } else {
            "USBFILE disabled\r\n"
        }
    } else if action.eq_ignore_ascii_case("RW") || action.eq_ignore_ascii_case("MAINTENANCE") {
        "USBFILE write modes unavailable in this firmware\r\n"
    } else {
        help
    };
    let _ = out.write_str(response);
    true
}

#[cfg(feature = "remote-maintenance")]
static ACTIVE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
#[cfg(feature = "remote-maintenance")]
static FAULT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

#[cfg(feature = "remote-maintenance")]
pub fn maintenance_fault() -> bool {
    FAULT.load(core::sync::atomic::Ordering::Relaxed)
}

#[cfg(feature = "remote-maintenance")]
pub fn maintenance_busy() -> bool {
    ACTIVE.load(core::sync::atomic::Ordering::Relaxed)
}

fn admit() -> Option<(u32, bool)> {
    #[cfg(feature = "remote-maintenance")]
    if crate::maintenance::pending() { return None; }
    critical_section::with(|cs| {
        let mut access = ACCESS.borrow_ref_mut(cs);
        access
            .until
            .take()
            .filter(|until| Instant::now() < *until)?;
        Some((access.revision, access.writable))
    })
}

fn permitted(revision: u32) -> bool {
    #[cfg(feature = "remote-maintenance")]
    if crate::maintenance::pending() { return false; }
    critical_section::with(|cs| ACCESS.borrow_ref(cs).revision == revision)
}

struct Mailbox {
    operation: u32,
    bytes: [u8; ipc::PACKET_BYTES],
    count: usize,
}

static MAILBOX: Mutex<RefCell<Mailbox>> = Mutex::new(RefCell::new(Mailbox {
    operation: 0,
    bytes: [0; ipc::PACKET_BYTES],
    count: 0,
}));

#[derive(Clone, Copy)]
pub struct Worker(pub usize, pub Loaded);

#[derive(Clone, Copy)]
pub enum Source {
    Resident(Worker),
    #[cfg(feature = "usbfile-on-demand")]
    Deferred(Deferred),
}

#[cfg(feature = "usbfile-on-demand")]
#[derive(Clone, Copy)]
pub(crate) struct Deferred {
    pub slot: usize,
    pub ram: usize,
    pub identity: ([u8; littledors_runtime::HEADER], u64, usize),
}

#[cfg(feature = "usbfile-on-demand")]
static DEFERRED_STATUS: Mutex<core::cell::Cell<DeferredStatus>> =
    Mutex::new(core::cell::Cell::new(DeferredStatus::Idle));

#[cfg(feature = "usbfile-on-demand")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum DeferredStatus {
    Idle,
    Running,
    Busy,
    Failed,
    Quarantined,
}

#[cfg(feature = "usbfile-on-demand")]
fn deferred_status() -> DeferredStatus {
    critical_section::with(|cs| DEFERRED_STATUS.borrow(cs).get())
}

#[cfg(feature = "usbfile-on-demand")]
fn report(status: DeferredStatus) {
    critical_section::with(|cs| DEFERRED_STATUS.borrow(cs).set(status));
}

impl Source {
    fn status(self) -> &'static str {
        match self {
            Self::Resident(_) => "USBFILE resident\r\n",
            #[cfg(feature = "usbfile-on-demand")]
            Self::Deferred(_) => match deferred_status() {
                DeferredStatus::Idle => "USBFILE unloaded\r\n",
                DeferredStatus::Running => "USBFILE active\r\n",
                DeferredStatus::Busy => "USBFILE BUSY (Arena or lease)\r\n",
                DeferredStatus::Failed => "USBFILE load failed\r\n",
                DeferredStatus::Quarantined => "USBFILE quarantined until reboot\r\n",
            },
        }
    }

    fn can_arm(self) -> bool {
        match self {
            Self::Resident(_) => true,
            #[cfg(feature = "usbfile-on-demand")]
            Self::Deferred(deferred) => {
                if matches!(
                    deferred_status(),
                    DeferredStatus::Quarantined | DeferredStatus::Running
                ) {
                    return false;
                }
                if !crate::native_services::supervision_available() {
                    report(DeferredStatus::Busy);
                    return false;
                }
                let (_, largest) = crate::load_arena::inventory(crate::load_arena::profile());
                if largest as usize >= deferred.ram.next_multiple_of(8) {
                    true
                } else {
                    report(DeferredStatus::Busy);
                    false
                }
            }
        }
    }

    fn start(self) -> Result<Active, i32> {
        match self {
            Self::Resident(worker) => Ok(Active {
                worker,
                #[cfg(feature = "usbfile-on-demand")]
                deferred: None,
            }),
            #[cfg(feature = "usbfile-on-demand")]
            Self::Deferred(spec) => spec.start(),
        }
    }
}

struct Active {
    worker: Worker,
    #[cfg(feature = "usbfile-on-demand")]
    deferred: Option<DeferredLease>,
}

#[cfg(feature = "usbfile-on-demand")]
struct DeferredLease {
    allocation: littledors_runtime::arena::Allocation,
    registry: littledors_runtime::services::Registry<1>,
}

#[cfg(feature = "usbfile-on-demand")]
impl Deferred {
    fn start(self) -> Result<Active, i32> {
        use crate::capsule::{Failure, open};
        use littledors_runtime::{Error, Kind, boot::service_description, services};
        use littledors_sdk::{BUSY, IO};
        if !Source::Deferred(self).can_arm() {
            return Err(BUSY);
        }
        let (image, allocation) = open(PATH, Kind::Service, |capsule| {
            if !capsule.plan.relocatable
                || capsule.plan.ram != self.ram
                || capsule.identity() != self.identity
            {
                return Err(Error::Integrity);
            }
            capsule.arena()
        })
        .map_err(|error| {
            let busy = matches!(
                error,
                Failure::Module(Error::NoMemory | Error::Occupied)
                    | Failure::Open(littledors_storage::VfsError::Busy)
            );
            report(if busy {
                DeferredStatus::Busy
            } else {
                DeferredStatus::Failed
            });
            if busy { BUSY } else { IO }
        })?;
        let worker = Worker(self.slot, image);
        let mut registry = services::Registry::new();
        let result = registry.start(&[service_description(PATH)], 0, |id, phase, arg| {
            call_slot(worker.0, worker.1, id, phase, arg)
        });
        if let Err(error) = result {
            let quiet = !matches!(error, services::Error::Shutdown(_))
                && crate::vfs_abi::try_retire(crate::vfs_abi::Slot::Service(worker.0), image)
                    .is_ok();
            if reclaim(worker, allocation, quiet) {
                report(DeferredStatus::Failed);
            }
            return Err(IO);
        }
        report(DeferredStatus::Running);
        Ok(Active {
            worker,
            deferred: Some(DeferredLease {
                allocation,
                registry,
            }),
        })
    }
}

#[cfg(feature = "usbfile-on-demand")]
fn reclaim(worker: Worker, allocation: littledors_runtime::arena::Allocation, quiet: bool) -> bool {
    let released = crate::capsule::retire_xip(worker.1, quiet).is_ok();
    if crate::load_arena::reclaim(allocation, quiet && released).is_err() {
        report(DeferredStatus::Quarantined);
        #[cfg(feature = "remote-maintenance")]
        FAULT.store(true, core::sync::atomic::Ordering::Relaxed);
        return false;
    }
    true
}

impl Active {
    #[cfg(not(feature = "usbfile-on-demand"))]
    fn stop(self) {}

    #[cfg(feature = "usbfile-on-demand")]
    fn stop(self) {
        self.stop_with(call_slot);
    }

    #[cfg(feature = "usbfile-on-demand")]
    fn stop_with(self, mut dispatch: impl FnMut(usize, Loaded, u32, u32, u32) -> i32) {
        if let Some(mut lease) = self.deferred {
            let Worker(slot, image) = self.worker;
            let quiet = lease
                .registry
                .stop(|id, phase, arg| dispatch(slot, image, id, phase, arg))
                .is_ok()
                && crate::vfs_abi::try_retire(crate::vfs_abi::Slot::Service(slot), image).is_ok();
            if reclaim(self.worker, lease.allocation, quiet) {
                report(DeferredStatus::Idle);
            }
        }
    }
}

impl Worker {
    fn call(self, operation: u32, bytes: &mut [u8], input: usize) -> (i32, usize) {
        critical_section::with(|cs| {
            let mut mailbox = MAILBOX.borrow_ref_mut(cs);
            mailbox.operation = operation;
            mailbox.count = input;
            mailbox.bytes[..input].copy_from_slice(&bytes[..input]);
        });
        let result = call_slot(self.0, self.1, ID, littledors_sdk::IPC, operation);
        let count = critical_section::with(|cs| {
            let mut mailbox = MAILBOX.borrow_ref_mut(cs);
            mailbox.operation = 0;
            let count = if operation == ipc::NEXT_PACKET {
                mailbox.count
            } else {
                0
            };
            bytes[..count].copy_from_slice(&mailbox.bytes[..count]);
            count
        });
        (result, count)
    }

    async fn retire(self, packet: &mut [u8]) {
        let _ = self.call(ipc::END_SESSION, packet, 0);
        // Handles belong to the image's VFS owner. Release even if the module
        // reported a transport or STOP failure. Never re-admit a live owner.
        while crate::vfs_abi::try_retire(crate::vfs_abi::Slot::Service(self.0), self.1).is_err() {
            Timer::after_millis(5).await;
        }
    }
}

pub fn vfs_allowed(operation: u32) -> bool {
    use littledors_sdk::vfs as w;
    matches!(
        operation,
        w::OPEN | w::CLOSE | w::READ | w::STAT | w::READDIR
    ) && critical_section::with(|cs| MAILBOX.borrow_ref(cs).operation == ipc::PACKET)
}

/// # Safety
/// The call frame identifies the current capsule and owns its memory.
pub unsafe fn volume_info(
    image: Loaded,
    operation: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    output_len: usize,
) -> i32 {
    if !critical_section::with(|cs| MAILBOX.borrow_ref(cs).operation == ipc::PACKET) {
        return INVALID;
    }
    let counts = if operation == ipc::VOLUMES {
        (0, 1)
    } else {
        (1, 9)
    };
    if (input_len, output_len) != counts
        || !image.allows_buffer(input.addr(), input_len, false)
        || !image.allows_buffer(output.addr(), output_len, true)
    {
        return INVALID;
    }
    let volume = if input_len == 0 {
        0
    } else {
        unsafe { input.read() }
    };
    let mut info = [0; 9];
    let result = crate::storage::with(|vfs| {
        vfs.refresh_media();
        let volumes = 1
            | (u8::from(vfs.is_auxiliary_path("/sd")) << 1)
            | (u8::from(vfs.is_auxiliary_path("/ram")) << 2);
        if operation == ipc::VOLUMES {
            info[0] = volumes;
        } else if !matches!(volume, 1 | 2 | 4) || volume & volumes == 0 {
            return Ok(littledors_sdk::NOT_FOUND);
        } else if volume == 1 {
            info[0] = 1; // total known, free unknown
            info[1..5].copy_from_slice(&(littledors_storage::IMAGE_SIZE as u32).to_le_bytes());
        }
        Ok(output_len as i32)
    })
    .unwrap_or(littledors_sdk::BUSY);
    if result >= 0 {
        unsafe { output.copy_from_nonoverlapping(info.as_ptr(), output_len) };
    }
    result
}

/// # Safety
/// The call frame identifies the current capsule and owns its memory.
pub unsafe fn dispatch(
    image: Loaded,
    operation: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    output_len: usize,
) -> i32 {
    #[cfg(feature = "stage1-upload")]
    if (ipc::WRITE_MODE..=ipc::WRITE_RESULT).contains(&operation) {
        return unsafe { upload::dispatch(image, operation, input, input_len, output, output_len) };
    }
    if input_len > ipc::PACKET_BYTES
        || output_len > ipc::PACKET_BYTES
        || !image.allows_buffer(input.addr(), input_len, false)
        || !image.allows_buffer(output.addr(), output_len, true)
    {
        return INVALID;
    }
    critical_section::with(|cs| {
        let mut mailbox = MAILBOX.borrow_ref_mut(cs);
        match (operation, mailbox.operation) {
            (ipc::PULL, ipc::START_SESSION | ipc::PACKET)
                if input_len == 0 && output_len >= mailbox.count =>
            {
                if mailbox.count != 0 {
                    unsafe {
                        output.copy_from_nonoverlapping(mailbox.bytes.as_ptr(), mailbox.count)
                    };
                }
                mailbox.count as i32
            }
            (ipc::PUSH, ipc::NEXT_PACKET)
                if input_len != 0 && output_len == 0 && mailbox.count == 0 =>
            {
                unsafe {
                    mailbox
                        .bytes
                        .as_mut_ptr()
                        .copy_from_nonoverlapping(input, input_len)
                };
                mailbox.count = input_len;
                0
            }
            _ => INVALID,
        }
    })
}

pub async fn run(mut cdc: Cdc<'_>, link: &Link, source: Source) -> ! {
    let mut packet = [0; ipc::PACKET_BYTES];
    loop {
        let epoch = link.wait_session().await;
        let Either::Second(first) = select(
            link.session_ended(epoch),
            wait_assertion(&mut cdc, &mut packet),
        )
        .await
        else {
            continue;
        };
        // A queued IN packet from an earlier session must be consumed or reset.
        if !embassy_rp::pac::USB_DPRAM
            .ep_in_buffer_control(4)
            .read()
            .available(0)
            && let Some((revision, writable)) = admit()
            && let Ok(active) = source.start()
        {
            #[cfg(feature = "remote-maintenance")]
            ACTIVE.store(true, core::sync::atomic::Ordering::Relaxed);
            let worker = active.worker;
            #[cfg(feature = "stage1-upload")]
            upload::begin_session(writable);
            #[cfg(feature = "stage1-upload")]
            let mut upload = upload::Transfer::new(worker.1.base, revision);
            #[cfg(not(feature = "stage1-upload"))]
            let _ = writable;
            let mut hello = [0; 5];
            hello[..4].copy_from_slice(&revision.to_le_bytes());
            hello[4] = board();
            if worker.call(ipc::START_SESSION, &mut hello, 5).0 == 0 {
                select(
                    link.session_ended(epoch),
                    transfer(&mut cdc, worker, &mut packet, revision, first,
                        #[cfg(feature = "stage1-upload")] &mut upload),
                )
                .await;
            }
            // Finish the session before unloading. This cleanup cannot be
            // dropped by a second USB configuration change.
            worker.retire(&mut packet).await;
            #[cfg(feature = "stage1-upload")]
            {
                upload::begin_session(false);
                upload.cleanup().await;
            }
            active.stop();
            #[cfg(feature = "remote-maintenance")]
            ACTIVE.store(false, core::sync::atomic::Ordering::Relaxed);
        }
        // Responses and surplus bytes from this DTR epoch cannot start a
        // second session, even if a user has already re-armed the service.
        select(link.session_ended(epoch), async {
            while cdc.dtr() {
                let _ = with_timeout(Duration::from_millis(5), cdc.read_packet(&mut packet)).await;
                Timer::after_millis(1).await;
            }
        })
        .await;
    }
}

async fn wait_assertion(cdc: &mut Cdc<'_>, packet: &mut [u8]) -> Option<usize> {
    cdc.wait_connection().await;
    while !cdc.dtr() {
        if let Ok(Ok(count)) = with_timeout(Duration::from_millis(5), cdc.read_packet(packet)).await
            && cdc.dtr()
            && count != 0
        {
            return Some(count);
        }
    }
    None
}

fn board() -> u8 {
    match (
        cfg!(feature = "picocalc"),
        cfg!(feature = "kagura-display"),
        cfg!(littledors_rp2350),
    ) {
        (true, false, false) => 1,
        (true, false, true) => 2,
        (false, true, false) => 3,
        (false, true, true) => 4,
        _ => 0,
    }
}

async fn transfer(
    cdc: &mut Cdc<'_>,
    worker: Worker,
    packet: &mut [u8],
    revision: u32,
    mut first: Option<usize>,
    #[cfg(feature = "stage1-upload")] upload: &mut upload::Transfer,
) {
    let mut deadline = Instant::now() + IDLE;
    while cdc.dtr() && permitted(revision) && Instant::now() < deadline {
        let count = if let Some(count) = first.take() {
            count
        } else {
            match with_timeout(Duration::from_millis(5), cdc.read_packet(packet)).await {
                Err(_) | Ok(Ok(0)) => continue,
                Ok(Err(_)) => return,
                Ok(Ok(count)) => count,
            }
        };
        if !cdc.dtr() || !permitted(revision) {
            return;
        }
        let status = worker.call(ipc::PACKET, packet, count).0;
        match status {
            0 => continue, // A partial frame does not extend the deadline.
            1 => {}
            #[cfg(feature = "stage1-upload")]
            ipc::MUTATION_PENDING => upload.serve(|| cdc.dtr() && permitted(revision)).await,
            _ => return,
        }
        let mut full_packet = false;
        loop {
            if !cdc.dtr() || !permitted(revision) {
                return;
            }
            let (status, count) = worker.call(ipc::NEXT_PACKET, packet, 0);
            if count != 0 && status == 1 {
                if !write(cdc, &packet[..count]).await {
                    return;
                }
                full_packet = count == ipc::PACKET_BYTES;
                continue;
            }
            if full_packet && !write(cdc, &[]).await {
                return;
            }
            if status != 0 {
                return;
            }
            break;
        }
        deadline = Instant::now() + IDLE;
        embassy_futures::yield_now().await;
    }
}

async fn write(cdc: &mut Cdc<'_>, packet: &[u8]) -> bool {
    with_timeout(IO_TIMEOUT, cdc.write_packet(packet))
        .await
        .is_ok_and(|result| result.is_ok())
}
