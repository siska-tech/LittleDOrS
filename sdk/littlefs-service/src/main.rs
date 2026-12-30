#![no_std]
#![no_main]

use core::cell::UnsafeCell;
#[cfg(not(feature = "littlefs-rc2"))]
use littlecore_littlefs_core as lfs_core;
#[cfg(feature = "littlefs-rc2")]
use littlefs_core_rc2 as lfs_core;
use lfs_core::streaming::{
    DirectoryState, DirectoryToken, Error, FileKindOrDirectory, Geometry, ReadDevice, StreamingFs,
};
use littledors_sdk::{
    Api, DEINIT, INIT, INVALID, IO, IPC, NO_RESOURCE, NOT_FOUND, START, STOP, UNSUPPORTED, vfs,
};

mod protocol;
use protocol as wire;

struct Medium {
    dispatch: littledors_sdk::Dispatch,
    generation: u32,
    #[cfg(feature = "hybrid-hot")]
    ram_base: usize,
}

impl ReadDevice for Medium {
    type Error = ();

    fn read(&mut self, block: u32, offset: u32, output: &mut [u8]) -> Result<(), ()> {
        #[cfg(feature = "hybrid-hot")]
        let read: unsafe extern "C" fn(
            littledors_sdk::Dispatch,
            *const u32,
            *mut u8,
            u32,
        ) -> i32 = unsafe { core::mem::transmute(self.ram_base | 1) };
        #[cfg(not(feature = "hybrid-hot"))]
        let read = media_read;
        let request = [self.generation, block, offset];
        let result = unsafe {
            read(
                self.dispatch,
                request.as_ptr(),
                output.as_mut_ptr(),
                output.len() as u32,
            )
        };
        (result == output.len() as i32).then_some(()).ok_or(())
    }
}

#[cfg_attr(feature = "hybrid-hot", unsafe(link_section = ".hot.media_read"))]
#[cfg_attr(feature = "hybrid-hot", unsafe(no_mangle))]
unsafe extern "C" fn media_read(
    dispatch: littledors_sdk::Dispatch,
    request: *const u32,
    output: *mut u8,
    len: u32,
) -> i32 {
    unsafe { dispatch(wire::ID, wire::MEDIA_READ, request.cast(), 12, output, len) }
}

struct Root {
    fs: StreamingFs<Medium, 128>,
    cursor: Option<DirectoryToken>,
}

struct Module {
    mailbox: wire::Mailbox,
    initialized: bool,
    generation: u32,
    root: Option<Root>,
}

#[repr(transparent)]
struct SingleCaller(#[cfg_attr(feature = "extent", allow(dead_code))] UnsafeCell<Module>);
// The experimental loader calls on Core 0 only. The private read callback
// copies from NOR and has no path that can enter this module.
unsafe impl Sync for SingleCaller {}

#[cfg_attr(feature = "extent", unsafe(link_section = ".data.module_state"))]
#[cfg_attr(feature = "extent", unsafe(no_mangle))]
#[cfg_attr(feature = "extent", used)]
static MODULE: SingleCaller = SingleCaller(UnsafeCell::new(Module {
    mailbox: wire::Mailbox::new(),
    initialized: false,
    generation: 0,
    root: None,
}));

fn status(error: Error) -> i32 {
    match error {
        Error::NotFound => NOT_FOUND,
        Error::NotDirectory => wire::NOT_DIR,
        Error::IsDirectory => wire::IS_DIR,
        Error::NameTooLong => wire::BAD_NAME,
        Error::InvalidPath => INVALID,
        Error::OutOfRange => wire::OUT_OF_BOUNDS,
        Error::TooManyFiles | Error::TooManyOpenDirectories => NO_RESOURCE,
        Error::RecoveryRequired(_) => wire::RECOVERY_PENDING,
        Error::Io => IO,
        _ => wire::CORRUPT,
    }
}

fn kind(value: FileKindOrDirectory) -> Result<u32, i32> {
    match value {
        FileKindOrDirectory::Directory => Ok(u32::from(vfs::DIRECTORY)),
        FileKindOrDirectory::File(_) => Ok(u32::from(vfs::FILE)),
        FileKindOrDirectory::Superblock => Err(wire::CORRUPT),
    }
}

fn operation(root: &mut Root, mailbox: &mut wire::Mailbox) -> Result<i32, i32> {
    let mut directory = DirectoryState::new();
    let path = mailbox
        .path
        .get(..mailbox.path_len as usize)
        .ok_or(INVALID)?;
    if core::str::from_utf8(path).is_err() {
        return Err(wire::BAD_UTF8);
    }
    match mailbox.operation {
        wire::STAT => {
            let entry = root.fs.stat(path, &mut directory).map_err(status)?;
            mailbox.kind = kind(entry.kind)?;
            mailbox.size = entry.size;
            Ok(0)
        }
        wire::READ => {
            let output = mailbox
                .bytes
                .get_mut(..mailbox.count as usize)
                .ok_or(INVALID)?;
            let token = root.fs.open_file(path, &mut directory).map_err(status)?;
            let result = root
                .fs
                .seek_file(token, mailbox.offset)
                .and_then(|_| root.fs.read_file(token, output));
            root.fs.close_file(token).map_err(status)?;
            result.map(|count| count as i32).map_err(status)
        }
        wire::OPEN_DIR if root.cursor.is_none() => {
            root.cursor = Some(root.fs.open_dir(path, &mut directory).map_err(status)?);
            Ok(0)
        }
        wire::NEXT_DIR => {
            let token = root.cursor.ok_or(INVALID)?;
            let Some(entry) = root
                .fs
                .read_dir(token, &mut directory, &mut mailbox.bytes)
                .map_err(status)?
            else {
                return Ok(0);
            };
            if core::str::from_utf8(&mailbox.bytes[..entry.name_len as usize]).is_err() {
                return Err(wire::BAD_UTF8);
            }
            mailbox.kind = kind(entry.kind)?;
            mailbox.size = entry.size;
            Ok(i32::from(entry.name_len))
        }
        wire::CLOSE_DIR => {
            let token = root.cursor.take().ok_or(INVALID)?;
            root.fs.close_dir(token).map_err(status)?;
            Ok(0)
        }
        _ => Err(INVALID),
    }
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
#[cfg(not(feature = "extent"))]
unsafe extern "C" fn module_entry(api: *const Api, context: u32, op: u32, arg: u32) -> i32 {
    unsafe { run(api, context, op, arg, MODULE.0.get()) }
}

// The Phase 7 trampoline supplies the allocation base in r9. Capture it
// before entering compiler-generated code, using a normal fifth AAPCS arg.
#[cfg(feature = "extent")]
core::arch::global_asm!(
    ".section .text.module_entry, \"ax\", %progbits",
    ".global module_entry",
    ".thumb_func",
    "module_entry:",
    "push {{r4, lr}}",
    "sub sp, #8",
    "mov r4, r9",
    "str r4, [sp]",
    "ldr r4, 1f",
    "str r4, [sp, #4]",
    "bl extent_entry",
    "add sp, #8",
    "pop {{r4, pc}}",
    ".balign 4",
    "1: .word MODULE_STATE_OFFSET",
);

#[cfg(feature = "extent")]
#[unsafe(no_mangle)]
unsafe extern "C" fn extent_entry(
    api: *const Api,
    context: u32,
    op: u32,
    arg: u32,
    base: usize,
    offset: usize,
) -> i32 {
    unsafe {
        run(
            api,
            context,
            op,
            arg,
            (base + offset) as *mut Module,
            #[cfg(feature = "hybrid-hot")]
            base,
        )
    }
}

unsafe fn run(
    api: *const Api,
    context: u32,
    op: u32,
    arg: u32,
    state: *mut Module,
    #[cfg(feature = "hybrid-hot")] ram_base: usize,
) -> i32 {
    if context != wire::ID || api.is_null() {
        return INVALID;
    }
    let api = unsafe { &*api };
    if !api.compatible(0) {
        return UNSUPPORTED;
    }
    let state = unsafe { &mut *state };
    match op {
        INIT if !state.initialized && arg == wire::PROBE_MAILBOX => {
            state.initialized = true;
            #[cfg(feature = "fault-init")]
            return IO;
            #[cfg(not(feature = "fault-init"))]
            0
        }
        IPC if state.initialized && arg == wire::PROBE_MAILBOX && state.root.is_none() => {
            (&raw mut state.mailbox).addr() as i32
        }
        START if state.initialized && state.root.is_none() && arg != 0 => {
            let geometry = Geometry {
                block_size: wire::BLOCK_BYTES,
                block_count: wire::BLOCKS - u32::from(cfg!(feature = "fault-mount")),
            };
            let medium = Medium {
                dispatch: api.dispatch,
                generation: arg,
                #[cfg(feature = "hybrid-hot")]
                ram_base,
            };
            match StreamingFs::mount(medium, geometry) {
                Ok(fs) => {
                    state.root = Some(Root { fs, cursor: None });
                    state.generation = arg;
                    0
                }
                Err(error) => status(error),
            }
        }
        IPC if arg == wire::RUN && state.mailbox.generation == state.generation => {
            let Some(root) = state.root.as_mut() else {
                return INVALID;
            };
            operation(root, &mut state.mailbox).unwrap_or_else(|error| error)
        }
        STOP => {
            if cfg!(feature = "fault-stop") {
                return IO;
            }
            if let Some(root) = state.root.take() {
                root.fs.unmount();
            }
            state.generation = 0;
            0
        }
        DEINIT if state.root.is_none() => {
            state.initialized = false;
            0
        }
        _ => INVALID,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
