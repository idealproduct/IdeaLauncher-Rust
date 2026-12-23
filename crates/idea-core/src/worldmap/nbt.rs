//! Read-only NBT tree that borrows names and arrays from the source buffer.

use anyhow::{anyhow, bail, Result};

#[derive(Debug, Clone)]
pub enum Tag<'a> {
    Int(i64),
    Float(f64),
    Text(&'a [u8]),
    /// Raw big-endian contents of a byte, int or long array.
    Bytes(&'a [u8]),
    Ints(&'a [u8]),
    Longs(&'a [u8]),
    List(Vec<Tag<'a>>),
    Compound(Vec<(&'a [u8], Tag<'a>)>),
}

impl<'a> Tag<'a> {
    pub fn get(&self, name: &str) -> Option<&Tag<'a>> {
        match self {
            Tag::Compound(items) => items.iter().find(|(key, _)| *key == name.as_bytes()).map(|(_, value)| value),
            _ => None,
        }
    }
    pub fn path(&self, names: &[&str]) -> Option<&Tag<'a>> {
        names.iter().try_fold(self, |tag, name| tag.get(name))
    }
    pub fn int(&self) -> Option<i64> {
        match self {
            Tag::Int(value) => Some(*value),
            _ => None,
        }
    }
    pub fn float(&self) -> Option<f64> {
        match self {
            Tag::Float(value) => Some(*value),
            Tag::Int(value) => Some(*value as f64),
            _ => None,
        }
    }
    pub fn text(&self) -> Option<&'a str> {
        match self {
            Tag::Text(value) => std::str::from_utf8(value).ok(),
            _ => None,
        }
    }
    pub fn bytes(&self) -> Option<&'a [u8]> {
        match self {
            Tag::Bytes(value) => Some(value),
            _ => None,
        }
    }
    pub fn longs(&self) -> Option<Vec<u64>> {
        match self {
            Tag::Longs(value) => {
                Some(value.chunks_exact(8).map(|b| u64::from_be_bytes(b.try_into().unwrap())).collect())
            }
            _ => None,
        }
    }
    pub fn ints(&self) -> Option<Vec<i32>> {
        match self {
            Tag::Ints(value) => {
                Some(value.chunks_exact(4).map(|b| i32::from_be_bytes(b.try_into().unwrap())).collect())
            }
            _ => None,
        }
    }
    pub fn list(&self) -> &[Tag<'a>] {
        match self {
            Tag::List(items) => items,
            _ => &[],
        }
    }
    pub fn entries(&self) -> &[(&'a [u8], Tag<'a>)] {
        match self {
            Tag::Compound(items) => items,
            _ => &[],
        }
    }
}

/// Large parts of a chunk that no map needs.
const SKIPPED: &[&[u8]] = &[
    b"block_entities", b"TileEntities", b"entities", b"Entities", b"structures", b"Structures", b"block_ticks",
    b"fluid_ticks", b"TileTicks", b"LiquidTicks", b"PostProcessing", b"CarvingMasks", b"SkyLight", b"BlockLight",
];

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

/// Parses an uncompressed NBT document.
pub fn parse(data: &[u8]) -> Result<Tag<'_>> {
    let mut reader = Reader { data, at: 0 };
    if reader.byte()? != 10 {
        bail!("not an NBT compound");
    }
    reader.name()?;
    reader.value(10, 0)
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(len).filter(|e| *e <= self.data.len()).ok_or_else(|| anyhow!("NBT truncated"))?;
        let slice = &self.data[self.at..end];
        self.at = end;
        Ok(slice)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn int(&mut self, len: usize) -> Result<i64> {
        let bytes = self.take(len)?;
        let start = if bytes[0] & 0x80 != 0 { -1i64 } else { 0 };
        Ok(bytes.iter().fold(start, |acc, b| (acc << 8) | *b as i64))
    }
    fn name(&mut self) -> Result<&'a [u8]> {
        let len = self.int(2)? as u16 as usize;
        self.take(len)
    }
    fn array(&mut self, item: usize) -> Result<&'a [u8]> {
        let len = usize::try_from(self.int(4)?)?;
        self.take(len.checked_mul(item).ok_or_else(|| anyhow!("NBT truncated"))?)
    }
    fn value(&mut self, kind: u8, depth: usize) -> Result<Tag<'a>> {
        if depth > 128 {
            bail!("NBT nested too deeply");
        }
        Ok(match kind {
            1 => Tag::Int(self.int(1)?),
            2 => Tag::Int(self.int(2)?),
            3 => Tag::Int(self.int(4)?),
            4 => Tag::Int(self.int(8)?),
            5 => Tag::Float(f32::from_be_bytes(self.take(4)?.try_into()?) as f64),
            6 => Tag::Float(f64::from_be_bytes(self.take(8)?.try_into()?)),
            7 => Tag::Bytes(self.array(1)?),
            8 => Tag::Text(self.name()?),
            9 => {
                let item = self.byte()?;
                let len = self.int(4)?.max(0) as usize;
                let mut items = vec![];
                if item != 0 {
                    // Every item takes at least one byte, so a corrupt length ends in an error.
                    items.reserve(len.min(4096));
                    for _ in 0..len {
                        items.push(self.value(item, depth + 1)?);
                    }
                }
                Tag::List(items)
            }
            10 => {
                let mut items = vec![];
                loop {
                    let kind = self.byte()?;
                    if kind == 0 {
                        break;
                    }
                    let name = self.name()?;
                    if SKIPPED.contains(&name) {
                        self.skip(kind, depth + 1)?;
                    } else {
                        items.push((name, self.value(kind, depth + 1)?));
                    }
                }
                Tag::Compound(items)
            }
            11 => Tag::Ints(self.array(4)?),
            12 => Tag::Longs(self.array(8)?),
            _ => bail!("unknown NBT tag"),
        })
    }
    fn skip(&mut self, kind: u8, depth: usize) -> Result<()> {
        if depth > 128 {
            bail!("NBT nested too deeply");
        }
        match kind {
            1 => drop(self.take(1)?),
            2 => drop(self.take(2)?),
            3 | 5 => drop(self.take(4)?),
            4 | 6 => drop(self.take(8)?),
            7 => drop(self.array(1)?),
            8 => drop(self.name()?),
            9 => {
                let item = self.byte()?;
                let len = self.int(4)?;
                if item != 0 {
                    for _ in 0..len {
                        self.skip(item, depth + 1)?;
                    }
                }
            }
            10 => loop {
                let kind = self.byte()?;
                if kind == 0 {
                    break;
                }
                self.name()?;
                self.skip(kind, depth + 1)?;
            },
            11 => drop(self.array(4)?),
            12 => drop(self.array(8)?),
            _ => bail!("unknown NBT tag"),
        }
        Ok(())
    }
}
