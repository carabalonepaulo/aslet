use godot::builtin::{GString, VariantType};
use godot::prelude::*;

use crate::error::{Error, InternalError};

use super::statement::RawStmt;

/// Reusable UTF-8 arena for all text parameters of one call.
///
/// Layout: for each string, `[len: u32 LE][utf8 bytes]`, in value order. One
/// buffer, no offset table. A row is fully encoded before it is bound, so
/// `SQLITE_STATIC` pointers stay valid across that row's `step`; the next row
/// can grow the buffer because the previous row is already reset.
pub struct TextArena {
    bytes: Vec<u8>,
}

impl TextArena {
    pub fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Appends every string in `values`, in order.
    pub fn encode_row(&mut self, values: &VarArray) {
        for value in values.iter_shared() {
            if value.get_type() == VariantType::STRING {
                let text: GString = value.to();
                let header = self.bytes.len();
                self.bytes.extend_from_slice(&[0u8; 4]);
                for ch in text.chars().iter() {
                    let mut buffer = [0u8; 4];
                    let encoded = ch.encode_utf8(&mut buffer);
                    self.bytes.extend_from_slice(encoded.as_bytes());
                }
                let len = (self.bytes.len() - header - 4) as u32;
                self.bytes[header..header + 4].copy_from_slice(&len.to_le_bytes());
            }
        }
    }

    /// Reads the next text entry and advances `cursor`.
    fn text(&self, cursor: &mut usize) -> Option<(&[u8], usize)> {
        let header_end = cursor.checked_add(4)?;
        let header = self.bytes.get(*cursor..header_end)?;
        let len = u32::from_le_bytes(header.try_into().ok()?) as usize;
        let end = header_end.checked_add(len)?;
        let bytes = self.bytes.get(header_end..end)?;
        *cursor = end;
        Some((bytes, len))
    }
}

pub fn bind_row(
    stmt: &mut RawStmt,
    values: &VarArray,
    arena: &TextArena,
    cursor: &mut usize,
) -> Result<(), Error> {
    for (index, value) in values.iter_shared().enumerate() {
        let text = if value.get_type() == VariantType::STRING {
            Some(arena.text(cursor).ok_or(InternalError::InvalidBatch)?)
        } else {
            None
        };
        stmt.bind(index + 1, &value, text)?;
    }
    Ok(())
}

pub fn check_param_count(stmt: &RawStmt, expected: usize) -> Result<(), Error> {
    let actual = stmt.param_count();
    if actual != expected {
        return Err(rusqlite::Error::InvalidParameterCount(expected, actual).into());
    }
    Ok(())
}
