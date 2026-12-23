//! Fast, complete Minecraft Java Edition NBT binary parser (big-endian, all 13 tag types).

use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum NbtError {
    #[error("unexpected EOF at offset {0}")]
    Eof(usize),
    #[error("unknown NBT tag id {0} at offset {1}")]
    UnknownTag(u8, usize),
    #[error("expected root compound tag (10), got {0}")]
    InvalidRoot(u8),
    #[error("invalid negative length {0} at offset {1}")]
    NegativeLength(i32, usize),
}

pub type Result<T> = std::result::Result<T, NbtError>;

pub const TAG_END: u8 = 0;
pub const TAG_BYTE: u8 = 1;
pub const TAG_SHORT: u8 = 2;
pub const TAG_INT: u8 = 3;
pub const TAG_LONG: u8 = 4;
pub const TAG_FLOAT: u8 = 5;
pub const TAG_DOUBLE: u8 = 6;
pub const TAG_BYTE_ARRAY: u8 = 7;
pub const TAG_STRING: u8 = 8;
pub const TAG_LIST: u8 = 9;
pub const TAG_COMPOUND: u8 = 10;
pub const TAG_INT_ARRAY: u8 = 11;
pub const TAG_LONG_ARRAY: u8 = 12;

#[derive(Debug, Clone)]
pub enum NbtTag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    List(u8, Vec<NbtTag>),
    Compound(Vec<(String, NbtTag)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl NbtTag {
    pub fn as_compound(&self) -> Option<&[(String, NbtTag)]> {
        match self {
            NbtTag::Compound(entries) => Some(entries),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&NbtTag> {
        self.as_compound()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            NbtTag::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_i8(&self) -> Option<i8> {
        match self {
            NbtTag::Byte(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            NbtTag::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[NbtTag]> {
        match self {
            NbtTag::List(_, items) => Some(items),
            _ => None,
        }
    }

    pub fn as_long_array(&self) -> Option<&[i64]> {
        match self {
            NbtTag::LongArray(v) => Some(v),
            _ => None,
        }
    }

    pub fn properties_to_btree(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        if let Some(entries) = self.as_compound() {
            for (k, v) in entries {
                if let Some(s) = v.as_str() {
                    map.insert(k.clone(), s.to_owned());
                }
            }
        }
        map
    }
}

pub struct NbtReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> NbtReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    #[inline]
    fn read_slice(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or(NbtError::Eof(self.pos))?;
        if end > self.buf.len() {
            return Err(NbtError::Eof(self.pos));
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    #[inline]
    pub fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_slice(1)?[0])
    }

    #[inline]
    pub fn read_i16(&mut self) -> Result<i16> {
        let s = self.read_slice(2)?;
        Ok(i16::from_be_bytes([s[0], s[1]]))
    }

    #[inline]
    pub fn read_u16(&mut self) -> Result<u16> {
        let s = self.read_slice(2)?;
        Ok(u16::from_be_bytes([s[0], s[1]]))
    }

    #[inline]
    pub fn read_i32(&mut self) -> Result<i32> {
        let s = self.read_slice(4)?;
        Ok(i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    #[inline]
    pub fn read_i64(&mut self) -> Result<i64> {
        let s = self.read_slice(8)?;
        Ok(i64::from_be_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }

    #[inline]
    pub fn read_string(&mut self) -> Result<String> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_slice(len)?;
        Ok(match std::str::from_utf8(bytes) {
            Ok(s) => s.to_owned(),
            Err(_) => String::from_utf8_lossy(bytes).into_owned(),
        })
    }

    #[inline]
    pub fn read_str_ref(&mut self) -> Result<&'a [u8]> {
        let len = self.read_u16()? as usize;
        self.read_slice(len)
    }

    pub fn parse_root(&mut self) -> Result<(String, NbtTag)> {
        let tag_id = self.read_u8()?;
        if tag_id != TAG_COMPOUND {
            return Err(NbtError::InvalidRoot(tag_id));
        }
        let name = self.read_string()?;
        let val = self.read_payload(TAG_COMPOUND)?;
        Ok((name, val))
    }

    pub fn read_payload(&mut self, tag_id: u8) -> Result<NbtTag> {
        match tag_id {
            TAG_BYTE => Ok(NbtTag::Byte(self.read_u8()? as i8)),
            TAG_SHORT => Ok(NbtTag::Short(self.read_i16()?)),
            TAG_INT => Ok(NbtTag::Int(self.read_i32()?)),
            TAG_LONG => Ok(NbtTag::Long(self.read_i64()?)),
            TAG_FLOAT => {
                let s = self.read_slice(4)?;
                Ok(NbtTag::Float(f32::from_be_bytes([s[0], s[1], s[2], s[3]])))
            }
            TAG_DOUBLE => {
                let s = self.read_slice(8)?;
                Ok(NbtTag::Double(f64::from_be_bytes([
                    s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
                ])))
            }
            TAG_BYTE_ARRAY => {
                let pos = self.pos;
                let len = self.read_i32()?;
                if len < 0 {
                    return Err(NbtError::NegativeLength(len, pos));
                }
                let raw = self.read_slice(len as usize)?;
                Ok(NbtTag::ByteArray(raw.iter().map(|&b| b as i8).collect()))
            }
            TAG_STRING => Ok(NbtTag::String(self.read_string()?)),
            TAG_LIST => {
                let elem_type = self.read_u8()?;
                let len = self.read_i32()?;
                if len <= 0 {
                    return Ok(NbtTag::List(elem_type, Vec::new()));
                }
                let mut items = Vec::with_capacity(len as usize);
                for _ in 0..len {
                    items.push(self.read_payload(elem_type)?);
                }
                Ok(NbtTag::List(elem_type, items))
            }
            TAG_COMPOUND => {
                let mut entries = Vec::new();
                loop {
                    let child_id = self.read_u8()?;
                    if child_id == TAG_END {
                        break;
                    }
                    let key = self.read_string()?;
                    let val = self.read_payload(child_id)?;
                    entries.push((key, val));
                }
                Ok(NbtTag::Compound(entries))
            }
            TAG_INT_ARRAY => {
                let pos = self.pos;
                let len = self.read_i32()?;
                if len < 0 {
                    return Err(NbtError::NegativeLength(len, pos));
                }
                let raw = self.read_slice((len as usize) * 4)?;
                let mut out = Vec::with_capacity(len as usize);
                for ch in raw.chunks_exact(4) {
                    out.push(i32::from_be_bytes([ch[0], ch[1], ch[2], ch[3]]));
                }
                Ok(NbtTag::IntArray(out))
            }
            TAG_LONG_ARRAY => {
                let pos = self.pos;
                let len = self.read_i32()?;
                if len < 0 {
                    return Err(NbtError::NegativeLength(len, pos));
                }
                let raw = self.read_slice((len as usize) * 8)?;
                let mut out = Vec::with_capacity(len as usize);
                for ch in raw.chunks_exact(8) {
                    out.push(i64::from_be_bytes([
                        ch[0], ch[1], ch[2], ch[3], ch[4], ch[5], ch[6], ch[7],
                    ]));
                }
                Ok(NbtTag::LongArray(out))
            }
            other => Err(NbtError::UnknownTag(other, self.pos)),
        }
    }

    /// Skip payload without allocating (used for fast selective chunk scanning).
    pub fn skip_payload(&mut self, tag_id: u8) -> Result<()> {
        match tag_id {
            TAG_BYTE => {
                self.read_slice(1)?;
            }
            TAG_SHORT => {
                self.read_slice(2)?;
            }
            TAG_INT | TAG_FLOAT => {
                self.read_slice(4)?;
            }
            TAG_LONG | TAG_DOUBLE => {
                self.read_slice(8)?;
            }
            TAG_BYTE_ARRAY => {
                let pos = self.pos;
                let len = self.read_i32()?;
                if len < 0 {
                    return Err(NbtError::NegativeLength(len, pos));
                }
                self.read_slice(len as usize)?;
            }
            TAG_STRING => {
                let len = self.read_u16()? as usize;
                self.read_slice(len)?;
            }
            TAG_LIST => {
                let elem_type = self.read_u8()?;
                let len = self.read_i32()?;
                if len > 0 {
                    for _ in 0..len {
                        self.skip_payload(elem_type)?;
                    }
                }
            }
            TAG_COMPOUND => loop {
                let child_id = self.read_u8()?;
                if child_id == TAG_END {
                    break;
                }
                let klen = self.read_u16()? as usize;
                self.read_slice(klen)?;
                self.skip_payload(child_id)?;
            },
            TAG_INT_ARRAY => {
                let pos = self.pos;
                let len = self.read_i32()?;
                if len < 0 {
                    return Err(NbtError::NegativeLength(len, pos));
                }
                self.read_slice((len as usize) * 4)?;
            }
            TAG_LONG_ARRAY => {
                let pos = self.pos;
                let len = self.read_i32()?;
                if len < 0 {
                    return Err(NbtError::NegativeLength(len, pos));
                }
                self.read_slice((len as usize) * 8)?;
            }
            other => return Err(NbtError::UnknownTag(other, self.pos)),
        }
        Ok(())
    }
}
