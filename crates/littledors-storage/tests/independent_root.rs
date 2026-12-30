#![cfg(feature = "independent-littlefs")]

use core::cell::Cell;
use littledors_storage::littlefs::{Finished, Handle, Mode, Op};
use littledors_storage::{
    DirEntry, Mutation, OPEN_READ, OPEN_WRITE, RamVolume, ReadOnlyVolume, RootService, Vfs,
    VfsError,
};

struct Root {
    volume: RamVolume<'static>,
    generation: Cell<u32>,
}

impl RootService for Root {
    fn stat(&self, path: &str) -> Result<DirEntry, VfsError> {
        Ok(self.volume.stat(path)?)
    }
    fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), VfsError> {
        Ok(self.volume.read_dir(path, visit)?)
    }
    fn read_at(&self, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, VfsError> {
        Ok(self.volume.read_at(path, offset, output)?)
    }
    fn read_handle(&self, _: Handle, _: u32, _: &mut [u8]) -> Result<usize, VfsError> {
        panic!("independent reads must use VFS ownership and offsets")
    }
    fn close(&self, _: Handle) {
        panic!("independent reads do not publish worker handles")
    }
    fn submit(&self, _: u32, _: Op, _: &[u8], _: &[u8]) -> Result<u32, VfsError> {
        panic!("the RO worker cannot receive a VFS 1.1 write")
    }
    fn poll(&self, _: u32, _: u32) -> Result<Option<Finished>, VfsError> {
        panic!("the VFS owns RO completions")
    }
    fn arena_exit(&self, _: u32) {}
    fn generation(&self) -> u32 {
        self.generation.get()
    }
    fn mode(&self) -> Mode {
        Mode::ReadOnly
    }
}

#[test]
fn root_publish_and_close_fence_owners_generations_and_completions() {
    let root = Root {
        volume: RamVolume::new(&[("demo", b"abc")]).unwrap(),
        generation: Cell::new(1),
    };
    let mut vfs = Vfs::new();
    vfs.mount_independent(&root).unwrap();
    assert_eq!(vfs.mount_independent(&root), Err(VfsError::AlreadyMounted));
    assert_eq!(vfs.service_state(), Some((1, Mode::ReadOnly)));
    let initial = vfs.open_owned(7, "/demo").unwrap();
    let open = Mutation::OpenEx {
        flags: OPEN_READ,
        path: "/demo",
    };
    let pending = vfs.submit(7, open).unwrap();
    assert_eq!(vfs.poll(8, pending, &mut [0; 8]), Err(VfsError::Stale));
    assert_eq!(vfs.submit(7, open), Err(VfsError::Busy));
    let mut token = [0; 8];
    assert_eq!(vfs.poll(7, pending, &mut token), Ok(Some(8)));
    let file = vfs.owned_file(7, u64::from_le_bytes(token)).unwrap();
    let mut output = [0; 3];
    assert_eq!(vfs.read(file, &mut output), Ok(3));
    assert_eq!(&output, b"abc");
    assert_eq!(vfs.poll(7, pending, &mut token), Err(VfsError::Stale));
    assert_eq!(
        vfs.submit(
            7,
            Mutation::OpenEx {
                flags: OPEN_WRITE,
                path: "/demo"
            }
        ),
        Err(VfsError::ReadOnly),
    );
    let discarded = vfs.submit(7, open).unwrap();
    vfs.close_independent().unwrap();
    assert_eq!(vfs.stat("/demo"), Err(VfsError::NotMounted));
    root.generation.set(2);
    vfs.mount_independent(&root).unwrap();
    assert_eq!(vfs.service_state(), Some((2, Mode::ReadOnly)));
    assert_eq!(
        vfs.owned_file(7, Vfs::token(initial)),
        Err(VfsError::InvalidHandle)
    );
    assert_eq!(vfs.poll(7, discarded, &mut token), Err(VfsError::Stale));
    let fresh = vfs.submit(7, open).unwrap();
    assert_ne!(fresh, discarded);
    vfs.release_owner(7);
    assert_eq!(vfs.poll(7, fresh, &mut token), Err(VfsError::Stale));
}
