use littledors_sdk::{INVALID, IO, vfs};

pub const PATH: &str = "/imejp.ldj";

pub struct File {
    handle: Option<vfs::FileId>,
    size: u32,
}

impl File {
    pub const fn new() -> Self {
        Self {
            handle: None,
            size: 0,
        }
    }

    pub fn media<'a, 'b>(&'a mut self, vfs: &'b vfs::Client<'b>) -> VfsMedia<'a, 'b> {
        VfsMedia { state: self, vfs }
    }
}

pub struct VfsMedia<'a, 'b> {
    state: &'a mut File,
    vfs: &'b vfs::Client<'b>,
}

impl crate::imejp::dictionary::Media for VfsMedia<'_, '_> {
    fn validate(&mut self) -> Result<(), i32> {
        let handle = self.state.handle.ok_or(IO)?;
        self.vfs.seek(handle, 0)
    }

    fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<usize, i32> {
        let handle = self.state.handle.ok_or(IO)?;
        self.vfs.seek(handle, offset)?;
        self.vfs.read(handle, out)
    }
}

impl crate::imejp::Media for VfsMedia<'_, '_> {
    fn size(&mut self) -> Result<u32, i32> {
        if self.state.handle.is_none() {
            let entry = self.vfs.stat(PATH)?;
            if entry.directory || entry.size > 262144 {
                return Err(INVALID);
            }
            self.state.handle = Some(self.vfs.open(PATH)?);
            self.state.size = entry.size;
        }
        Ok(self.state.size)
    }

    fn close(&mut self) -> Result<(), i32> {
        if let Some(handle) = self.state.handle {
            match self.vfs.close(handle) {
                Ok(()) | Err(INVALID) => self.state.handle = None,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}
