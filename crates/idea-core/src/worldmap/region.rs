//! Region files (`r.<x>.<z>.mca`). They are opened for reading only and with
//! full sharing, so a running game is never kept from writing them.

use anyhow::{anyhow, bail, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAX_CHUNK: u64 = 64 * 1024 * 1024;

pub struct Region {
    file: File,
    len: u64,
    path: PathBuf,
    header: Vec<u8>,
}

impl Region {
    /// `None` when the region does not exist or is empty.
    pub fn open(directory: &Path, x: i32, z: i32) -> Option<Self> {
        let path = directory.join(format!("r.{x}.{z}.mca"));
        let mut file = File::open(&path).ok()?;
        let len = file.metadata().ok()?.len();
        let mut header = vec![0; 4096];
        file.read_exact(&mut header).ok()?;
        Some(Self { file, len, path, header })
    }

    /// Whether the chunk was ever saved; it can still be unfinished or empty.
    pub fn has(&self, cx: i32, cz: i32) -> bool {
        let slot = ((cz & 31) * 32 + (cx & 31)) as usize * 4;
        self.header[slot..slot + 4] != [0; 4]
    }

    /// Decompressed NBT of a chunk, by its absolute chunk position.
    pub fn read(&mut self, cx: i32, cz: i32) -> Result<Option<Vec<u8>>> {
        let slot = ((cz & 31) * 32 + (cx & 31)) as usize * 4;
        let entry = u32::from_be_bytes(self.header[slot..slot + 4].try_into()?);
        let (offset, sectors) = ((entry >> 8) as u64 * 4096, (entry & 0xff) as u64);
        if offset < 8192 || sectors == 0 || offset + 5 > self.len {
            return Ok(None);
        }
        self.file.seek(SeekFrom::Start(offset))?;
        let mut head = [0; 5];
        self.file.read_exact(&mut head)?;
        let size = u32::from_be_bytes(head[..4].try_into()?) as u64;
        // The length covers the compression byte.
        if size == 0 || size > MAX_CHUNK || (head[4] & 0x80 == 0 && offset + 4 + size > self.len) {
            bail!("invalid chunk header");
        }
        let data = if head[4] & 0x80 != 0 {
            // Oversized chunks live in their own file.
            let external = self.path.with_file_name(format!("c.{cx}.{cz}.mcc"));
            let mut data = vec![];
            File::open(external)?.take(MAX_CHUNK).read_to_end(&mut data)?;
            data
        } else {
            let mut data = vec![0; size as usize - 1];
            self.file.read_exact(&mut data)?;
            data
        };
        decompress(head[4] & 0x7f, &data).map(Some)
    }
}

pub fn decompress(kind: u8, data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity((data.len() * 6).min(4 * 1024 * 1024));
    match kind {
        1 => drop(flate2::read::GzDecoder::new(data).take(MAX_CHUNK).read_to_end(&mut out)?),
        2 => drop(flate2::read::ZlibDecoder::new(data).take(MAX_CHUNK).read_to_end(&mut out)?),
        3 => out.extend_from_slice(data),
        4 => lz4_stream(data, &mut out)?,
        _ => bail!("unknown chunk compression {kind}"),
    }
    Ok(out)
}

/// lz4-java's block stream, used with `region-file-compression=lz4`.
fn lz4_stream(mut data: &[u8], out: &mut Vec<u8>) -> Result<()> {
    while data.len() >= 21 {
        if &data[..8] != b"LZ4Block" {
            bail!("invalid LZ4 block");
        }
        let packed = u32::from_le_bytes(data[9..13].try_into()?) as usize;
        let size = u32::from_le_bytes(data[13..17].try_into()?) as usize;
        if size == 0 {
            break;
        }
        let block = data.get(21..21 + packed).ok_or_else(|| anyhow!("LZ4 block truncated"))?;
        let end = out.len() + size;
        if end as u64 > MAX_CHUNK {
            bail!("chunk too large");
        }
        match data[8] & 0xf0 {
            0x10 => out.extend_from_slice(block),
            0x20 => lz4_block(block, out, end).ok_or_else(|| anyhow!("invalid LZ4 data"))?,
            _ => bail!("unknown LZ4 method"),
        }
        if out.len() != end {
            bail!("invalid LZ4 size");
        }
        data = &data[21 + packed..];
    }
    Ok(())
}

fn lz4_block(data: &[u8], out: &mut Vec<u8>, end: usize) -> Option<()> {
    let start = out.len();
    let mut at = 0;
    let length = |at: &mut usize, nibble: u8| -> Option<usize> {
        let mut value = nibble as usize;
        if nibble == 15 {
            loop {
                let byte = *data.get(*at)?;
                *at += 1;
                value += byte as usize;
                if byte != 255 {
                    break;
                }
            }
        }
        Some(value)
    };
    while at < data.len() {
        let token = data[at];
        at += 1;
        let literals = length(&mut at, token >> 4)?;
        out.extend_from_slice(data.get(at..at.checked_add(literals)?)?);
        at += literals;
        if at == data.len() {
            break;
        }
        let distance = u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?) as usize;
        at += 2;
        let copy = length(&mut at, token & 15)? + 4;
        if distance == 0 || distance > out.len() - start || out.len() + copy > end {
            return None;
        }
        for _ in 0..copy {
            out.push(out[out.len() - distance]);
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_lz4_streams() {
        // Literals "abc", then a match of 9 bytes at distance 3, then "d".
        let block = [0x35, b'a', b'b', b'c', 3, 0, 0x10, b'd'];
        let mut data = b"LZ4Block".to_vec();
        data.push(0x20);
        data.extend((block.len() as u32).to_le_bytes());
        data.extend(13u32.to_le_bytes());
        data.extend([0; 4]);
        data.extend(block);
        assert_eq!(decompress(4, &data).unwrap(), b"abcabcabcabcd");
        data[26] = 0;
        assert!(decompress(4, &data[..24]).is_err());
    }
}
