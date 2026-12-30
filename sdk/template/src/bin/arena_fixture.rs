#![no_std]
#![no_main]

use core::{arch::global_asm, mem::MaybeUninit};
use littledors_sdk::{Api, DEINIT, INIT, IPC, LOG, START, STEP, STOP};

global_asm!(include_str!("../../arena-example/entry.S"), options(raw));

const DATA_AND_BSS: usize = 24 + 1024;

#[unsafe(no_mangle)]
unsafe extern "C" fn arena_body(
    api: *const Api,
    owner: u32,
    operation: u32,
    _: u32,
    data: *mut u32,
    heap_bytes: usize,
) -> i32 {
    let bss = unsafe { data.add(6) };
    let heap = unsafe { data.byte_add(DATA_AND_BSS).cast::<u8>() };
    let far = unsafe { heap.add(heap_bytes - 1) };
    unsafe {
        #[cfg(feature = "realtime-fixture")]
        {
            use littledors_sdk::{UNSUPPORTED, io, realtime, vfs};
            let query = |operation| {
                ((*api).dispatch)(
                    owner,
                    operation,
                    core::ptr::null(),
                    0,
                    core::ptr::null_mut(),
                    0,
                )
            };
            if query(realtime::DISCOVER) != realtime::VERSION
                || query(realtime::CORE) != i32::from(operation == STEP)
                || query(vfs::DISCOVER) != UNSUPPORTED
                || query(io::ACQUIRE) != UNSUPPORTED
            {
                return -1;
            }
        }
        match operation {
            INIT => {
                if data.read_volatile() != 0x5068_6136
                    || data.add(4).read_volatile() as usize != data.addr()
                    || data.add(5).read_volatile() as usize != bss.addr()
                    || bss.read_volatile() != 0
                    || bss.add(255).read_volatile() != 0
                    || heap.read_volatile() != 0
                    || far.read_volatile() != 0
                {
                    return -1;
                }
                bss.write_volatile(41);
                bss.add(255).write_volatile(1);
                heap.write_volatile(17);
                far.write_volatile(23);
                data.add(1).write_volatile(42);
                if cfg!(feature = "realtime-init-fail") {
                    -1
                } else {
                    0
                }
            }
            STEP | IPC => {
                if cfg!(feature = "realtime-timeout") && !cfg!(feature = "realtime-pcm") {
                    loop {
                        core::hint::spin_loop();
                    }
                }
                let mut scratch = MaybeUninit::<[u8; 256]>::uninit();
                let stack = core::hint::black_box(scratch.as_mut_ptr().cast::<u8>());
                stack.write_volatile(heap.read_volatile());
                stack.add(255).write_volatile(far.read_volatile());
                if stack.read_volatile() != 17
                    || stack.add(255).read_volatile() != 23
                    || bss.read_volatile() + bss.add(255).read_volatile() != 42
                    || data.add(1).read_volatile() != 42
                {
                    return -1;
                }
                #[cfg(feature = "realtime-pcm")]
                if operation == STEP {
                    use littledors_sdk::{BUSY, realtime as pcm};
                    let dispatch = (*api).dispatch;
                    let no_input = core::ptr::null();
                    let no_output = core::ptr::null_mut();
                    if dispatch(owner, pcm::PCM_DISCOVER, no_input, 0, no_output, 0)
                        != pcm::PCM_VERSION
                    {
                        return -1;
                    }
                    let sequence = dispatch(owner, pcm::PCM_ACQUIRE, no_input, 0, no_output, 0);
                    if sequence == BUSY {
                        return 0;
                    }
                    if sequence < 0 {
                        return sequence;
                    }
                    if cfg!(feature = "realtime-timeout") && sequence > 0 {
                        loop {
                            core::hint::spin_loop();
                        }
                    }
                    if cfg!(feature = "realtime-pcm-delay") {
                        for _ in 0..100_000 {
                            core::hint::spin_loop();
                        }
                    }
                    for i in 0..pcm::PCM_BYTES {
                        let sample = (sequence as u32)
                            .wrapping_mul(17)
                            .wrapping_add(i as u32 * 3);
                        stack.add(i).write(sample as u8);
                    }
                    return dispatch(
                        owner,
                        pcm::PCM_COMMIT,
                        stack,
                        pcm::PCM_BYTES as u32,
                        no_output,
                        0,
                    );
                }
                if cfg!(feature = "realtime-fixture") {
                    0
                } else if operation == IPC {
                    42
                } else {
                    ((*api).dispatch)(owner, LOG, data.add(2).cast(), 8, core::ptr::null_mut(), 0)
                }
            }
            START | STOP | DEINIT => 0,
            _ => 0,
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
