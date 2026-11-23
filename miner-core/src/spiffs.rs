//! The files of a SPIFFS image, read only, in the layout of ESP-IDF's image builder with 256-byte
//! pages, 4 KiB blocks, 64-byte names and 4 bytes of metadata.
//!
//! Each block starts with a lookup page: the object id of each of its other pages, the high bit
//! set for an index page. An object's index pages list its data pages, the first one after its
//! size, type and name; each data page holds 251 bytes of the object after a 5-byte header.

use alloc::vec::Vec;
use heapless::String;

pub const PAGE: u32 = 256;
pub const BLOCK: u32 = 4096;
const PAGES_PER_BLOCK: u32 = BLOCK / PAGE;
const NAME_LEN: usize = 64;
const META_LEN: usize = 4;
const INDEX_BIT: u16 = 0x8000;
const FLAG_INDEX: u8 = 0xf8;
const FLAG_DATA: u8 = 0xfc;
/// The header of an index page, padded to 4 bytes; of a data page, unpadded.
const INDEX_HEADER: usize = 8;
const DATA_HEADER: usize = 5;
/// Where the first index page lists its data pages: after the size, type, name and metadata.
const FIRST_ENTRIES_AT: usize = INDEX_HEADER + 4 + 1 + NAME_LEN + META_LEN;
const FIRST_ENTRIES: u32 = (PAGE as usize - FIRST_ENTRIES_AT) as u32 / 2;
const LATER_ENTRIES: u32 = (PAGE as usize - INDEX_HEADER) as u32 / 2;
const DATA_SIZE: u32 = PAGE - DATA_HEADER as u32;

/// The image can't be read, or is not one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error;

/// Reads the image.
pub trait Flash {
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), Error>;
}

/// A file of the image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String<NAME_LEN>,
    pub size: u32,
    /// Its object id, and its index pages in order.
    id: u16,
    index: Vec<u16>,
}

/// The files of the image of `len` bytes.
pub fn files<F: Flash>(flash: &mut F, len: u32) -> Result<Vec<File>, Error> {
    // (object id, span, page) of each index page
    let mut pages: Vec<(u16, u16, u16)> = Vec::new();
    let mut lookup = [0u8; 2 * (PAGES_PER_BLOCK as usize - 1)];
    for block in 0..len / BLOCK {
        flash.read(block * BLOCK, &mut lookup)?;
        for (j, entry) in lookup.chunks_exact(2).enumerate() {
            let id = u16::from_le_bytes([entry[0], entry[1]]);
            if id == 0xffff || id == 0 || id & INDEX_BIT == 0 {
                continue;
            }
            let page = block * PAGES_PER_BLOCK + 1 + j as u32;
            let mut header = [0u8; 5];
            flash.read(page * PAGE, &mut header)?;
            let span = u16::from_le_bytes([header[2], header[3]]);
            if u16::from_le_bytes([header[0], header[1]]) == id && header[4] == FLAG_INDEX {
                pages.push((id & !INDEX_BIT, span, page as u16));
            }
        }
    }
    pages.sort_unstable();
    let mut files = Vec::new();
    for group in pages.chunk_by(|a, b| a.0 == b.0) {
        // every span from the first one
        if group.iter().enumerate().any(|(i, p)| usize::from(p.1) != i) {
            continue;
        }
        let first = u32::from(group[0].2) * PAGE;
        let mut info = [0u8; 4 + 1 + NAME_LEN];
        flash.read(first + INDEX_HEADER as u32, &mut info)?;
        let size = u32::from_le_bytes([info[0], info[1], info[2], info[3]]);
        let name = &info[5..];
        let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(NAME_LEN)];
        let Some(name) = core::str::from_utf8(name)
            .ok()
            .and_then(|n| String::try_from(n).ok())
        else {
            continue;
        };
        files.push(File {
            name,
            size,
            id: group[0].0,
            index: group.iter().map(|p| p.2).collect(),
        });
    }
    Ok(files)
}

/// Reads bytes of `file` from `offset` into `buf`, at most to the end of a data page. Returns
/// how many, 0 at the end of the file.
pub fn read<F: Flash>(
    flash: &mut F,
    file: &File,
    offset: u32,
    buf: &mut [u8],
) -> Result<usize, Error> {
    if offset >= file.size || buf.is_empty() {
        return Ok(0);
    }
    let k = offset / DATA_SIZE;
    let within = offset % DATA_SIZE;
    let (span, position, entries_at) = if k < FIRST_ENTRIES {
        (0, k, FIRST_ENTRIES_AT)
    } else {
        let later = k - FIRST_ENTRIES;
        (
            1 + later / LATER_ENTRIES,
            later % LATER_ENTRIES,
            INDEX_HEADER,
        )
    };
    let index = *file.index.get(span as usize).ok_or(Error)?;
    let mut entry = [0u8; 2];
    flash.read(
        u32::from(index) * PAGE + entries_at as u32 + 2 * position,
        &mut entry,
    )?;
    let page = u32::from(u16::from_le_bytes(entry)) * PAGE;
    let mut header = [0u8; DATA_HEADER];
    flash.read(page, &mut header)?;
    let id = u16::from_le_bytes([header[0], header[1]]);
    let data_span = u16::from_le_bytes([header[2], header[3]]);
    if id != file.id || u32::from(data_span) != k || header[4] != FLAG_DATA {
        return Err(Error);
    }
    let n = (buf.len() as u32)
        .min(DATA_SIZE - within)
        .min(file.size - offset) as usize;
    flash.read(page + DATA_HEADER as u32 + within, &mut buf[..n])?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;

    impl Flash for &[u8] {
        fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), Error> {
            let at = offset as usize;
            buf.copy_from_slice(self.get(at..at + buf.len()).ok_or(Error)?);
            Ok(())
        }
    }

    /// An image of `blocks` blocks holding `files`, in the builder's layout.
    fn image(blocks: u32, files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut img = vec![0xffu8; (blocks * BLOCK) as usize];
        let mut next = 0u32;
        let mut take = |img: &mut Vec<u8>, id: u16| -> u32 {
            if next.is_multiple_of(PAGES_PER_BLOCK) {
                next += 1;
            }
            let page = next;
            next += 1;
            let block = page / PAGES_PER_BLOCK;
            let j = (page % PAGES_PER_BLOCK - 1) as usize;
            let at = (block * BLOCK) as usize + 2 * j;
            img[at..at + 2].copy_from_slice(&id.to_le_bytes());
            page
        };
        for (n, (name, data)) in files.iter().enumerate() {
            let id = n as u16 + 1;
            let chunks: Vec<&[u8]> = data.chunks(DATA_SIZE as usize).collect();
            let spans = if chunks.len() as u32 <= FIRST_ENTRIES {
                1
            } else {
                1 + (chunks.len() as u32 - FIRST_ENTRIES).div_ceil(LATER_ENTRIES)
            };
            let index: Vec<u32> = (0..spans).map(|_| take(&mut img, id | INDEX_BIT)).collect();
            for (k, chunk) in chunks.iter().enumerate() {
                let page = take(&mut img, id);
                let at = (page * PAGE) as usize;
                img[at..at + 2].copy_from_slice(&id.to_le_bytes());
                img[at + 2..at + 4].copy_from_slice(&(k as u16).to_le_bytes());
                img[at + 4] = FLAG_DATA;
                img[at + 5..at + 5 + chunk.len()].copy_from_slice(chunk);
                let k = k as u32;
                let (span, entry) = if k < FIRST_ENTRIES {
                    (0, FIRST_ENTRIES_AT as u32 + 2 * k)
                } else {
                    let later = k - FIRST_ENTRIES;
                    (
                        1 + later / LATER_ENTRIES,
                        INDEX_HEADER as u32 + 2 * (later % LATER_ENTRIES),
                    )
                };
                let at = (index[span as usize] * PAGE + entry) as usize;
                img[at..at + 2].copy_from_slice(&(page as u16).to_le_bytes());
            }
            for (span, page) in index.iter().enumerate() {
                let at = (page * PAGE) as usize;
                img[at..at + 2].copy_from_slice(&(id | INDEX_BIT).to_le_bytes());
                img[at + 2..at + 4].copy_from_slice(&(span as u16).to_le_bytes());
                img[at + 4] = FLAG_INDEX;
                if span == 0 {
                    img[at + 8..at + 12].copy_from_slice(&(data.len() as u32).to_le_bytes());
                    img[at + 12] = 1;
                    img[at + 13..at + 13 + NAME_LEN + META_LEN].fill(0);
                    img[at + 13..at + 13 + name.len()].copy_from_slice(name.as_bytes());
                }
            }
        }
        img
    }

    fn whole(img: &[u8], file: &File) -> Vec<u8> {
        let mut flash = img;
        let mut out = Vec::new();
        let mut buf = [0u8; 100];
        loop {
            let n = read(&mut flash, file, out.len() as u32, &mut buf).unwrap();
            if n == 0 {
                return out;
            }
            out.extend_from_slice(&buf[..n]);
        }
    }

    #[test]
    fn small_and_large_files() {
        let small = b"hello, spiffs".to_vec();
        // more data pages than the first index page lists
        let large: Vec<u8> = (0..60_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let img = image(80, &[("/index.html.gz", &small), ("/main.js.gz", &large)]);
        let mut flash = &img[..];
        let files = files(&mut flash, img.len() as u32).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].name, "/index.html.gz");
        assert_eq!(files[1].name, "/main.js.gz");
        assert_eq!(files[1].size, 60_000);
        assert!(files[1].index.len() > 1);
        assert_eq!(whole(&img, &files[0]), small);
        assert_eq!(whole(&img, &files[1]), large);
    }

    #[test]
    fn an_empty_image() {
        let img = vec![0xffu8; 8 * BLOCK as usize];
        let mut flash = &img[..];
        assert!(files(&mut flash, img.len() as u32).unwrap().is_empty());
    }

    /// A real image, when `SPIFFS_IMAGE` names one: its files read whole.
    #[test]
    fn a_real_image() {
        let Ok(path) = std::env::var("SPIFFS_IMAGE") else {
            return;
        };
        let img = std::fs::read(path).unwrap();
        let mut flash = &img[..];
        let files = files(&mut flash, img.len() as u32).unwrap();
        assert!(files.iter().any(|f| f.name == "/index.html.gz"));
        for file in &files {
            assert_eq!(whole(&img, file).len() as u32, file.size, "{}", file.name);
        }
    }
}
