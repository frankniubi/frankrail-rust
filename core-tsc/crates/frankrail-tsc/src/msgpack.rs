//! Zero-copy streaming MessagePack decoder for MTR 4.0.5/4.0.6 persistence files.
//!
//! MTR stores every entity (stations, platforms, rails, routes, depots, sidings,
//! lifts, settings, signal-blocks) as a raw MessagePack map with string keys.
//! This decoder operates directly over `&[u8]` without intermediate DOM allocation.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("unexpected end of input at byte offset {0}")]
    UnexpectedEof(usize),
    #[error("unexpected MessagePack tag 0x{tag:02x} at byte offset {pos}: expected {expected}")]
    UnexpectedType {
        tag: u8,
        pos: usize,
        expected: &'static str,
    },
    #[error("invalid UTF-8 string at byte offset {0}")]
    InvalidUtf8(usize),
    #[error("invalid JSON fallback: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, DecodeError>;

/// Cursor over a MessagePack byte slice.
#[derive(Clone, Copy)]
pub struct MsgPackReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> MsgPackReader<'a> {
    #[inline]
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    #[inline]
    pub fn position(&self) -> usize {
        self.pos
    }

    #[inline]
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    #[inline]
    pub fn peek(&self) -> Result<u8> {
        self.buf
            .get(self.pos)
            .copied()
            .ok_or(DecodeError::UnexpectedEof(self.pos))
    }

    #[inline]
    fn read_u8(&mut self) -> Result<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Ok(b)
    }

    #[inline]
    fn read_slice(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(DecodeError::UnexpectedEof(self.pos))?;
        if end > self.buf.len() {
            return Err(DecodeError::UnexpectedEof(self.pos));
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    #[inline]
    fn read_be_u16(&mut self) -> Result<u16> {
        let s = self.read_slice(2)?;
        Ok(u16::from_be_bytes([s[0], s[1]]))
    }

    #[inline]
    fn read_be_u32(&mut self) -> Result<u32> {
        let s = self.read_slice(4)?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    #[inline]
    fn read_be_u64(&mut self) -> Result<u64> {
        let s = self.read_slice(8)?;
        Ok(u64::from_be_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }

    #[inline]
    pub fn read_map_len(&mut self) -> Result<usize> {
        let start = self.pos;
        let b = self.read_u8()?;
        match b {
            0x80..=0x8f => Ok((b & 0x0f) as usize),
            0xde => Ok(self.read_be_u16()? as usize),
            0xdf => Ok(self.read_be_u32()? as usize),
            _ => Err(DecodeError::UnexpectedType {
                tag: b,
                pos: start,
                expected: "map",
            }),
        }
    }

    #[inline]
    pub fn read_array_len(&mut self) -> Result<usize> {
        let start = self.pos;
        let b = self.read_u8()?;
        match b {
            0x90..=0x9f => Ok((b & 0x0f) as usize),
            0xdc => Ok(self.read_be_u16()? as usize),
            0xdd => Ok(self.read_be_u32()? as usize),
            _ => Err(DecodeError::UnexpectedType {
                tag: b,
                pos: start,
                expected: "array",
            }),
        }
    }

    #[inline]
    pub fn read_str(&mut self) -> Result<&'a str> {
        let start = self.pos;
        let b = self.read_u8()?;
        let len = match b {
            0xa0..=0xbf => (b & 0x1f) as usize,
            0xd9 => self.read_u8()? as usize,
            0xda => self.read_be_u16()? as usize,
            0xdb => self.read_be_u32()? as usize,
            _ => {
                return Err(DecodeError::UnexpectedType {
                    tag: b,
                    pos: start,
                    expected: "string",
                })
            }
        };
        let bytes = self.read_slice(len)?;
        std::str::from_utf8(bytes).map_err(|_| DecodeError::InvalidUtf8(start))
    }

    /// Reads a UTF-8 string lossily if needed (or empty string on nil).
    #[inline]
    pub fn read_string_lossy(&mut self) -> Result<String> {
        let start = self.pos;
        let b = self.read_u8()?;
        let len = match b {
            0xc0 => return Ok(String::new()),
            0xa0..=0xbf => (b & 0x1f) as usize,
            0xd9 => self.read_u8()? as usize,
            0xda => self.read_be_u16()? as usize,
            0xdb => self.read_be_u32()? as usize,
            _ => {
                return Err(DecodeError::UnexpectedType {
                    tag: b,
                    pos: start,
                    expected: "string",
                })
            }
        };
        let bytes = self.read_slice(len)?;
        Ok(match std::str::from_utf8(bytes) {
            Ok(s) => s.to_owned(),
            Err(_) => String::from_utf8_lossy(bytes).into_owned(),
        })
    }

    #[inline]
    pub fn read_bool(&mut self) -> Result<bool> {
        let start = self.pos;
        let b = self.read_u8()?;
        match b {
            0xc2 => Ok(false),
            0xc3 => Ok(true),
            0xc0 => Ok(false),
            _ => Err(DecodeError::UnexpectedType {
                tag: b,
                pos: start,
                expected: "bool",
            }),
        }
    }

    /// Reads any MessagePack integer into signed `i64` (preserving bit patterns for uint64,
    /// matching Java msgpack `asLong()`).
    #[inline]
    pub fn read_i64(&mut self) -> Result<i64> {
        let start = self.pos;
        let b = self.read_u8()?;
        match b {
            0x00..=0x7f => Ok(b as i64),
            0xe0..=0xff => Ok((b as i8) as i64),
            0xcc => Ok(self.read_u8()? as i64),
            0xcd => Ok(self.read_be_u16()? as i64),
            0xce => Ok(self.read_be_u32()? as i64),
            0xcf => Ok(self.read_be_u64()? as i64),
            0xd0 => Ok((self.read_u8()? as i8) as i64),
            0xd1 => Ok((self.read_be_u16()? as i16) as i64),
            0xd2 => Ok((self.read_be_u32()? as i32) as i64),
            0xd3 => Ok(self.read_be_u64()? as i64),
            0xc0 => Ok(0),
            _ => Err(DecodeError::UnexpectedType {
                tag: b,
                pos: start,
                expected: "integer",
            }),
        }
    }

    /// Reads float32, float64, or any integer into `f64`.
    #[inline]
    pub fn read_f64(&mut self) -> Result<f64> {
        let start = self.pos;
        let b = self.read_u8()?;
        match b {
            0xca => Ok(f32::from_bits(self.read_be_u32()?) as f64),
            0xcb => Ok(f64::from_bits(self.read_be_u64()?)),
            0x00..=0x7f => Ok(b as f64),
            0xe0..=0xff => Ok((b as i8) as f64),
            0xcc => Ok(self.read_u8()? as f64),
            0xcd => Ok(self.read_be_u16()? as f64),
            0xce => Ok(self.read_be_u32()? as f64),
            0xcf => Ok(self.read_be_u64()? as f64),
            0xd0 => Ok((self.read_u8()? as i8) as f64),
            0xd1 => Ok((self.read_be_u16()? as i16) as f64),
            0xd2 => Ok((self.read_be_u32()? as i32) as f64),
            0xd3 => Ok((self.read_be_u64()? as i64) as f64),
            0xc0 => Ok(0.0),
            _ => Err(DecodeError::UnexpectedType {
                tag: b,
                pos: start,
                expected: "float",
            }),
        }
    }

    #[inline]
    pub fn is_map_next(&self) -> bool {
        matches!(self.buf.get(self.pos), Some(0x80..=0x8f | 0xde | 0xdf))
    }

    #[inline]
    pub fn is_array_next(&self) -> bool {
        matches!(self.buf.get(self.pos), Some(0x90..=0x9f | 0xdc | 0xdd))
    }

    /// Skips a single arbitrary MessagePack value (recursively for arrays/maps).
    pub fn skip_value(&mut self) -> Result<()> {
        let start = self.pos;
        let b = self.read_u8()?;
        match b {
            0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2 | 0xc3 => Ok(()),
            0xcc | 0xd0 => {
                self.read_slice(1)?;
                Ok(())
            }
            0xcd | 0xd1 => {
                self.read_slice(2)?;
                Ok(())
            }
            0xce | 0xd2 | 0xca => {
                self.read_slice(4)?;
                Ok(())
            }
            0xcf | 0xd3 | 0xcb => {
                self.read_slice(8)?;
                Ok(())
            }
            0xa0..=0xbf => {
                self.read_slice((b & 0x1f) as usize)?;
                Ok(())
            }
            0xd9 | 0xc4 => {
                let n = self.read_u8()? as usize;
                self.read_slice(n)?;
                Ok(())
            }
            0xda | 0xc5 => {
                let n = self.read_be_u16()? as usize;
                self.read_slice(n)?;
                Ok(())
            }
            0xdb | 0xc6 => {
                let n = self.read_be_u32()? as usize;
                self.read_slice(n)?;
                Ok(())
            }
            0x90..=0x9f => {
                let n = (b & 0x0f) as usize;
                for _ in 0..n {
                    self.skip_value()?;
                }
                Ok(())
            }
            0xdc => {
                let n = self.read_be_u16()? as usize;
                for _ in 0..n {
                    self.skip_value()?;
                }
                Ok(())
            }
            0xdd => {
                let n = self.read_be_u32()? as usize;
                for _ in 0..n {
                    self.skip_value()?;
                }
                Ok(())
            }
            0x80..=0x8f => {
                let n = (b & 0x0f) as usize;
                for _ in 0..n {
                    self.skip_value()?;
                    self.skip_value()?;
                }
                Ok(())
            }
            0xde => {
                let n = self.read_be_u16()? as usize;
                for _ in 0..n {
                    self.skip_value()?;
                    self.skip_value()?;
                }
                Ok(())
            }
            0xdf => {
                let n = self.read_be_u32()? as usize;
                for _ in 0..n {
                    self.skip_value()?;
                    self.skip_value()?;
                }
                Ok(())
            }
            0xd4 => {
                self.read_slice(2)?;
                Ok(())
            }
            0xd5 => {
                self.read_slice(3)?;
                Ok(())
            }
            0xd6 => {
                self.read_slice(5)?;
                Ok(())
            }
            0xd7 => {
                self.read_slice(9)?;
                Ok(())
            }
            0xd8 => {
                self.read_slice(17)?;
                Ok(())
            }
            0xc7 => {
                let n = self.read_u8()? as usize;
                self.read_slice(n + 1)?;
                Ok(())
            }
            0xc8 => {
                let n = self.read_be_u16()? as usize;
                self.read_slice(n + 1)?;
                Ok(())
            }
            0xc9 => {
                let n = self.read_be_u32()? as usize;
                self.read_slice(n + 1)?;
                Ok(())
            }
            _ => Err(DecodeError::UnexpectedType {
                tag: b,
                pos: start,
                expected: "valid msgpack value",
            }),
        }
    }
}
