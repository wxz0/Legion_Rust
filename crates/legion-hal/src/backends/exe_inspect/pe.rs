//! Bounded, read-only inspection of the image headers and standard import directory.
use std::{
    collections::BTreeSet,
    io::{self, Read, Seek, SeekFrom},
};

use super::PeSubsystem;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_SECTIONS: usize = 96;
const SECTION_SIZE: usize = 40;
const MAX_IMPORTS: usize = 256;
const IMPORT_ENTRY_SIZE: usize = 20;
const MAX_DLL_NAME_BYTES: usize = 128;

pub(super) struct PeImage {
    pub subsystem: PeSubsystem,
    pub imports: Vec<String>,
}

pub(super) fn inspect(input: &mut (impl Read + Seek), len: u64) -> io::Result<PeImage> {
    let mut buffer = [0; MAX_HEADER_BYTES];
    let header = &mut buffer[..len.min(MAX_HEADER_BYTES as u64) as usize];
    input.seek(SeekFrom::Start(0))?;
    input.read_exact(header)?;
    let headers = Headers::parse(header, len).ok_or_else(invalid_image)?;
    // Retain the validated subsystem when an import table cannot be read safely.
    let imports = headers.imports(input).unwrap_or_default();
    Ok(PeImage {
        subsystem: headers.subsystem,
        imports,
    })
}

struct Headers<'a> {
    subsystem: PeSubsystem,
    image_headers_size: u32,
    sections: &'a [u8],
    import_directory: Option<(u32, u32)>,
    file_len: u64,
}

impl<'a> Headers<'a> {
    // Layout and field offsets: https://learn.microsoft.com/windows/win32/debug/pe-format
    fn parse(bytes: &'a [u8], file_len: u64) -> Option<Self> {
        if !bytes.starts_with(b"MZ") {
            return None;
        }
        let nt_offset = u32_at(bytes, 0x3c)? as usize;
        if nt_offset < 64 {
            return None;
        }
        let nt = bytes.get(nt_offset..)?;
        if !nt.starts_with(b"PE\0\0") {
            return None;
        }
        let section_count = u16_at(nt, 6)? as usize;
        let optional_size = u16_at(nt, 20)? as usize;
        let characteristics = u16_at(nt, 22)?;
        if !(1..=MAX_SECTIONS).contains(&section_count)
            || characteristics & 0x0002 == 0 // IMAGE_FILE_EXECUTABLE_IMAGE
            || characteristics & 0x2000 != 0
        // IMAGE_FILE_DLL
        {
            return None;
        }
        let section_start = 24 + optional_size;
        let optional = nt.get(24..section_start)?;
        let sections = nt.get(section_start..section_start + section_count * SECTION_SIZE)?;
        let directory_count_offset = match u16_at(optional, 0)? {
            0x10b => 92,  // PE32
            0x20b => 108, // PE32+
            _ => return None,
        };
        let directory_count = u32_at(optional, directory_count_offset)?;
        let image_headers_size = u32_at(optional, 60)?;
        if u64::from(image_headers_size) > file_len
            || (image_headers_size as usize) < nt_offset + section_start + sections.len()
        {
            return None;
        }
        let subsystem = match u16_at(optional, 68)? {
            2 => PeSubsystem::WindowsGui,
            3 => PeSubsystem::WindowsConsole,
            other => PeSubsystem::Other(other),
        };
        let import_directory = (directory_count > 1)
            .then(|| {
                let import = directory_count_offset + 4 + 8;
                Some((u32_at(optional, import)?, u32_at(optional, import + 4)?))
            })
            .flatten();
        Some(Self {
            subsystem,
            image_headers_size,
            sections,
            import_directory,
            file_len,
        })
    }

    // Return the file offset and the bytes left in the same mapped range.
    fn map_rva(&self, rva: u32) -> Option<(u64, u64)> {
        if rva < self.image_headers_size {
            return Some((u64::from(rva), u64::from(self.image_headers_size - rva)));
        }
        let mut ranges = self
            .sections
            .as_chunks::<SECTION_SIZE>()
            .0
            .iter()
            .filter_map(|section| {
                let virtual_address = u32_at(section, 12)?;
                let raw_size = u32_at(section, 16)?;
                let raw_offset = u32_at(section, 20)?;
                let delta = rva.checked_sub(virtual_address)?;
                if delta >= raw_size
                    || raw_offset < self.image_headers_size
                    || u64::from(raw_offset) + u64::from(raw_size) > self.file_len
                {
                    return None;
                }
                Some((
                    u64::from(raw_offset) + u64::from(delta),
                    u64::from(raw_size - delta),
                ))
            });
        let first = ranges.next()?;
        ranges.next().is_none().then_some(first)
    }

    fn imports(&self, input: &mut (impl Read + Seek)) -> io::Result<Vec<String>> {
        let Some((rva, len)) = self.import_directory.filter(|(rva, _)| *rva != 0) else {
            return Ok(Vec::new());
        };
        let (offset, available) = self.map_rva(rva).ok_or_else(invalid_image)?;
        const MAX_BYTES: usize = MAX_IMPORTS * IMPORT_ENTRY_SIZE;
        let len = u64::from(len).min(available).min(MAX_BYTES as u64) as usize;
        let mut table = [0; MAX_BYTES];
        input.seek(SeekFrom::Start(offset))?;
        input.read_exact(&mut table[..len])?;
        let (entries, _) = table[..len].as_chunks::<IMPORT_ENTRY_SIZE>();
        let mut names = BTreeSet::new();
        // The declared table size can stop before the terminator.
        for entry in entries
            .iter()
            .take_while(|entry| entry.iter().any(|&byte| byte != 0))
        {
            if let Some(rva) = u32_at(entry, 12).filter(|&rva| rva != 0)
                && let Some(name) = self.import_name(input, rva)
            {
                names.insert(name);
            }
        }
        Ok(names.into_iter().collect())
    }

    fn import_name(&self, input: &mut (impl Read + Seek), rva: u32) -> Option<String> {
        let (offset, available) = self.map_rva(rva)?;
        let mut name = [0; MAX_DLL_NAME_BYTES];
        let name = &mut name[..available.min(MAX_DLL_NAME_BYTES as u64) as usize];
        input.seek(SeekFrom::Start(offset)).ok()?;
        input.read_exact(name).ok()?;
        let end = name.iter().position(|&byte| byte == 0)?;
        let name = &name[..end];
        (!name.is_empty()
            && name.iter().all(|byte| {
                (byte.is_ascii_graphic() || *byte == b' ') && !matches!(*byte, b'/' | b'\\' | b':')
            }))
        .then(|| String::from_utf8_lossy(name).to_ascii_lowercase())
    }
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn invalid_image() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid or unsupported PE image",
    )
}
