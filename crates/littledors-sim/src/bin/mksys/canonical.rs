use canonical_lfs::streaming::{
    DirectoryState, FileKindOrDirectory, Geometry, ReadDevice, StreamingFs,
    format::{FORMAT_BLOCK_SIZE, FORMAT_PAGE_SIZE, FormatDevice, format},
    migration::{CopyFrame, CopyWorkspace, copy_unlinked},
    rw::{RwError, RwFs, VirtualNor, Workspace, mount_rw},
};
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};

const BLOCK: usize = FORMAT_BLOCK_SIZE as usize;
const PAGE: usize = FORMAT_PAGE_SIZE;
const PATH_BYTES: usize = littledors_storage::MAX_PATH_BYTES;
// LittleFS Studio also bounds the input/output image to 16 MiB.
const MAX_BYTES: usize = 16 * 1024 * 1024;

type Reader<'a> = StreamingFs<Slice<'a>, PAGE>;
type Writer<'id, 'work, 'image> = RwFs<'id, 'work, &'image mut Image, PAGE>;

fn geometry(size: usize) -> Result<Geometry, String> {
    if !(2 * BLOCK..=MAX_BYTES).contains(&size) || !size.is_multiple_of(BLOCK) {
        return Err(format!("invalid raw LittleFS partition length: {size}"));
    }
    Ok(Geometry {
        block_size: FORMAT_BLOCK_SIZE,
        block_count: (size / BLOCK) as u32,
    })
}

struct Slice<'a>(&'a [u8]);

impl ReadDevice for Slice<'_> {
    type Error = ();

    fn read(&mut self, block: u32, offset: u32, out: &mut [u8]) -> Result<(), ()> {
        let start = block as usize * BLOCK + offset as usize;
        out.copy_from_slice(self.0.get(start..start + out.len()).ok_or(())?);
        Ok(())
    }
}

struct Image {
    bytes: Vec<u8>,
    attempted: Vec<bool>,
    geometry: Geometry,
}

impl Image {
    fn formatted(size: usize) -> Result<Self, String> {
        let geometry = geometry(size)?;
        let mut image = Self {
            bytes: vec![0xff; size],
            attempted: vec![false; size / PAGE],
            geometry,
        };
        format(&mut &mut image, geometry, &mut [0; PAGE]).map_err(crate::debug)?;
        Ok(image)
    }

    fn edit<T>(
        &mut self,
        apply: impl for<'id> FnOnce(&mut Writer<'id, '_, '_>) -> Result<T, String>,
    ) -> Result<T, String> {
        mount_rw::<_, PAGE, _>(self, &mut Workspace::new(), |mut fs| {
            let result = apply(&mut fs)?;
            fs.unmount().map_err(crate::debug)?;
            Ok(result)
        })
        .map_err(crate::debug)?
    }
}

impl ReadDevice for &mut Image {
    type Error = ();

    fn read(&mut self, block: u32, offset: u32, out: &mut [u8]) -> Result<(), ()> {
        Slice(&self.bytes).read(block, offset, out)
    }
}

impl VirtualNor for &mut Image {
    fn has_complete_c_v2_11_3_history(&self) -> bool {
        true
    }

    fn geometry(&self) -> Geometry {
        self.geometry
    }

    fn program_size(&self) -> u32 {
        PAGE as u32
    }

    fn page_was_attempted(&mut self, block: u32, offset: u32) -> Result<bool, ()> {
        self.attempted
            .get(page_index(block, offset)?)
            .copied()
            .ok_or(())
    }

    fn program(&mut self, block: u32, offset: u32, page: &[u8; PAGE]) -> Result<(), ()> {
        let index = page_index(block, offset)?;
        let attempted = self.attempted.get_mut(index).ok_or(())?;
        if std::mem::replace(attempted, true) {
            return Err(());
        }
        let target = &mut self.bytes[index * PAGE..(index + 1) * PAGE];
        if target.iter().zip(page).any(|(old, new)| old & new != *new) {
            return Err(());
        }
        target.copy_from_slice(page);
        Ok(())
    }

    fn erase(&mut self, block: u32) -> Result<(), ()> {
        let start = block as usize * BLOCK;
        self.bytes
            .get_mut(start..start + BLOCK)
            .ok_or(())?
            .fill(0xff);
        self.attempted[start / PAGE..(start + BLOCK) / PAGE].fill(false);
        Ok(())
    }

    fn barrier(&mut self) -> Result<(), ()> {
        Ok(())
    }
}

fn page_index(block: u32, offset: u32) -> Result<usize, ()> {
    let offset = offset as usize;
    if offset >= BLOCK || !offset.is_multiple_of(PAGE) {
        return Err(());
    }
    Ok(block as usize * (BLOCK / PAGE) + offset / PAGE)
}

impl FormatDevice for &mut Image {
    fn capacity_bytes(&self) -> u64 {
        self.bytes.len() as u64
    }
    fn read_size(&self) -> u32 {
        1
    }
    fn program_size(&self) -> u32 {
        PAGE as u32
    }
    fn erase_block(&mut self, block: u32) -> Result<(), ()> {
        VirtualNor::erase(self, block)
    }
    fn program_page(&mut self, block: u32, page: &[u8; PAGE]) -> Result<(), ()> {
        VirtualNor::program(self, block, 0, page)
    }
    fn sync(&mut self) -> Result<(), ()> {
        VirtualNor::barrier(self)
    }
}

enum Entry {
    Directory(Vec<u8>),
    File(Vec<u8>, Vec<u8>),
}

#[derive(Default)]
pub struct Builder {
    entries: Vec<Entry>,
}

impl Builder {
    pub fn directory(&mut self, path: &[u8]) {
        self.entries.push(Entry::Directory(path.to_vec()));
    }

    pub fn file(&mut self, path: &[u8], data: &[u8]) {
        self.entries.push(Entry::File(path.to_vec(), data.to_vec()));
    }

    pub fn build(self, size: usize) -> Result<Vec<u8>, String> {
        let mut image = Image::formatted(size)?;
        image.edit(|fs| {
            for entry in self.entries {
                let (path, result) = match entry {
                    Entry::Directory(path) => {
                        let result = fs.mkdir(&path);
                        (path, result)
                    }
                    Entry::File(path, data) => {
                        let result = write_file(fs, &path, &data);
                        (path, result)
                    }
                };
                result.map_err(|e| format!("{path:?}: {e:?}"))?;
            }
            Ok(())
        })?;
        // Re-open the finished volume to validate the canonical RW metadata walk.
        image.edit(|_| Ok(()))?;
        Ok(image.bytes)
    }
}

fn write_file(fs: &mut Writer<'_, '_, '_>, path: &[u8], data: &[u8]) -> Result<(), RwError> {
    let file = fs.create(path, data)?;
    fs.close(file)
}

fn read_image(bytes: &[u8]) -> Result<Reader<'_>, String> {
    StreamingFs::mount(Slice(bytes), geometry(bytes.len())?).map_err(crate::debug)
}

fn migrate(bytes: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let mut source = read_image(bytes)?;
    let mut image = Image::formatted(size)?;
    image.edit(|destination| {
        let mut frames = vec![CopyFrame::new(); PATH_BYTES / 2 + 1];
        copy_unlinked(
            &mut source,
            destination,
            &mut CopyWorkspace::new(),
            &mut frames,
            &mut [0; PATH_BYTES],
            &mut [0; BLOCK],
        )
        .map_err(crate::debug)
    })?;
    image.edit(|_| Ok(()))?;
    compare(bytes, &image.bytes)?;
    Ok(image.bytes)
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct DirectoryEntry {
    name: Vec<u8>,
    directory: bool,
    size: u32,
}

fn entries(fs: &mut Reader<'_>, path: &[u8]) -> Result<Vec<DirectoryEntry>, String> {
    let mut state = DirectoryState::new();
    let directory = fs.open_dir(path, &mut state).map_err(crate::debug)?;
    let mut name = [0; 255];
    let mut entries = Vec::new();
    while let Some(entry) = fs
        .read_dir(directory, &mut state, &mut name)
        .map_err(crate::debug)?
    {
        if entry.kind != FileKindOrDirectory::Superblock {
            entries.push(DirectoryEntry {
                name: name[..usize::from(entry.name_len)].to_vec(),
                directory: entry.kind == FileKindOrDirectory::Directory,
                size: entry.size,
            });
        }
    }
    fs.close_dir(directory).map_err(crate::debug)?;
    entries.sort_unstable();
    Ok(entries)
}

fn compare(first: &[u8], second: &[u8]) -> Result<(), String> {
    let mut first = read_image(first)?;
    let mut second = read_image(second)?;
    let mut pending = vec![b"/".to_vec()];
    let mut a_bytes = [0; BLOCK];
    let mut b_bytes = [0; BLOCK];
    while let Some(parent) = pending.pop() {
        let children = entries(&mut first, &parent)?;
        if children != entries(&mut second, &parent)? {
            return Err(format!("migration directory mismatch: {parent:?}"));
        }
        for entry in children {
            let mut path = parent.clone();
            if path != b"/" {
                path.push(b'/');
            }
            path.extend(entry.name);
            if entry.directory {
                pending.push(path);
                continue;
            }
            let a = first
                .open_file(&path, &mut DirectoryState::new())
                .map_err(crate::debug)?;
            let b = second
                .open_file(&path, &mut DirectoryState::new())
                .map_err(crate::debug)?;
            loop {
                let a_len = first.read_file(a, &mut a_bytes).map_err(crate::debug)?;
                let b_len = second.read_file(b, &mut b_bytes).map_err(crate::debug)?;
                if a_len != b_len || a_bytes[..a_len] != b_bytes[..b_len] {
                    return Err(format!("migration file content mismatch: {path:?}"));
                }
                if a_len == 0 {
                    break;
                }
            }
            first.close_file(a).map_err(crate::debug)?;
            second.close_file(b).map_err(crate::debug)?;
        }
    }
    Ok(())
}

fn absent(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(format!("output already exists: {}", path.display())),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

// A same-directory hard link publishes the complete, synced file without
// replacing an existing path, including an alias of the original image.
pub fn publish(path: &Path, bytes: &[u8]) -> Result<(), String> {
    absent(path)?;
    let name = path.file_name().ok_or("missing output filename")?;
    let mut temporary_name = name.to_os_string();
    temporary_name.push(format!(".{}.partial", std::process::id()));
    let temporary = path.with_file_name(temporary_name);
    let mut file =
        File::create_new(&temporary).map_err(|e| format!("{}: {e}", temporary.display()))?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::hard_link(&temporary, path));
    let cleanup = fs::remove_file(&temporary);
    result
        .and(cleanup)
        .map_err(|e| format!("{}: {e}", path.display()))
}

pub fn migrate_cli(args: &[String]) -> Result<(), String> {
    let [source, destination, backup, size @ ..] = args else {
        return Err("usage: littledors-mksys --migrate-littlefs SOURCE DESTINATION BACKUP [DESTINATION_BYTES]".into());
    };
    let destination = Path::new(destination);
    let backup = Path::new(backup);
    absent(destination)?;
    absent(backup)?;
    if destination == backup {
        return Err("destination and backup must differ".into());
    }
    let file = File::open(source).map_err(crate::debug)?;
    let source_size = file.metadata().map_err(crate::debug)?.len();
    let source_size = usize::try_from(source_size).map_err(crate::debug)?;
    geometry(source_size)?;
    let size = match size {
        [] => source_size,
        [bytes] => bytes.parse().map_err(crate::debug)?,
        _ => return Err("expected at most one destination length".into()),
    };
    geometry(size)?;
    use std::io::Read;
    let mut bytes = Vec::with_capacity(source_size);
    file.take((source_size + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(crate::debug)?;
    if bytes.len() != source_size {
        return Err("source changed size while reading".into());
    }
    // Read-only mount also rejects an integrated medium whose declared
    // superblock geometry does not match the raw input length.
    read_image(&bytes)?;
    publish(backup, &bytes)?;
    let candidate = migrate(&bytes, size)?;
    publish(destination, &candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: usize = 128 * 1024;
    const FILES: [(&[u8], &[u8]); 4] = [
        (b"/nested/\xff", b"raw"),
        ("/nested/é".as_bytes(), b"NFC"),
        ("/nested/e\u{301}".as_bytes(), b"NFD"),
        (b"/nested/ctz", &[0xd7; 12000]),
    ];

    fn fixture() -> Vec<u8> {
        let mut builder = Builder::default();
        builder.directory(b"/nested");
        builder.directory(b"/empty");
        for (path, data) in FILES {
            builder.file(path, data);
        }
        builder.build(SIZE).unwrap()
    }

    #[test]
    fn reproducible_raw_tree() {
        let first = fixture();
        assert_eq!(first, fixture());
        let mut reader = read_image(&first).unwrap();
        assert_eq!(entries(&mut reader, b"/").unwrap().len(), 2);
        assert_eq!(entries(&mut reader, b"/empty").unwrap().len(), 0);
        for (path, expected) in FILES {
            let token = reader.open_file(path, &mut DirectoryState::new()).unwrap();
            let mut actual = vec![0; expected.len() + 1];
            let count = reader.read_file(token, &mut actual).unwrap();
            assert_eq!(&actual[..count], expected);
            reader.close_file(token).unwrap();
        }
    }

    #[test]
    fn no_space_does_not_produce_an_image() {
        let mut builder = Builder::default();
        builder.directory(b"/data");
        builder.file(b"/data/too-big", &[0xa5; SIZE]);
        assert!(builder.build(SIZE).unwrap_err().contains("NoSpace"));
    }

    #[test]
    fn copy_migration_preserves_tree_and_refuses_small_target() {
        use littlefs_rust::{Config, ImageBuilder};
        let mut legacy = ImageBuilder::new_with_options(
            Config {
                block_size: BLOCK,
                block_count: SIZE / BLOCK,
            },
            littledors_storage::legacy_options(),
        )
        .unwrap();
        legacy.create_dir("/nested").unwrap();
        legacy.create_dir("/empty").unwrap();
        for (path, data) in FILES.into_iter().skip(1) {
            legacy
                .add_ctz_file(std::str::from_utf8(path).unwrap(), data)
                .unwrap();
        }
        let legacy = legacy.build().unwrap();
        let mut image = Image::formatted(SIZE).unwrap();
        image.bytes.copy_from_slice(&legacy);
        assert_eq!(
            image.edit(|_| Ok(())).unwrap_err(),
            "Read(UnsupportedUnlinkedMetadata)"
        );
        let new = migrate(&legacy, SIZE).unwrap();
        compare(&legacy, &new).unwrap();
        assert!(migrate(&legacy, 3 * BLOCK).unwrap_err().contains("NoSpace"));
        assert!(
            migrate(&new, SIZE)
                .unwrap_err()
                .contains("UnsupportedSource")
        );
    }
}
