//! Raw parameter batches for the SQLite hot path.
//!
//! The batch is built on the main thread as one flat value array plus one UTF-8
//! arena. Text is converted once (Godot strings are UTF-32, SQLite text is
//! UTF-8/UTF-16); blobs keep a COW `PackedByteArray` handle. The worker can
//! then bind text/blob with `SQLITE_STATIC` and no extra copies.

use std::fmt;

use godot::builtin::{Array, GString, PackedByteArray, Variant, VariantType};

use crate::types::SendPacked;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildMode {
    /// Reserve `sum(GString::length())` bytes. Exact for ASCII, may grow for
    /// non-ASCII.
    LowerBound = 0,
    /// Scan `char::len_utf8()` first and reserve the exact UTF-8 size.
    Exact = 1,
    /// Reserve `sum(GString::length()) * 4` bytes, one encode pass.
    Upper4x = 2,
}

impl BuildMode {
    pub fn from_i64(value: i64) -> Self {
        match value {
            0 => Self::LowerBound,
            1 => Self::Exact,
            2 => Self::Upper4x,
            _ => Self::Exact,
        }
    }
}

#[derive(Debug)]
pub enum BuildError {
    InvalidRow,
    RaggedRows,
    Unsupported(VariantType),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRow => write!(f, "batch row is not an Array"),
            Self::RaggedRows => write!(f, "batch rows have different parameter counts"),
            Self::Unsupported(ty) => write!(f, "unsupported batch value type: {ty:?}"),
        }
    }
}

#[derive(Debug)]
#[allow(dead_code)]
pub enum RawValue {
    Null,
    Int(i64),
    Real(f64),
    Text { start: usize, len: usize },
    Blob(u32),
}

#[derive(Debug)]
#[allow(dead_code)]
pub struct RawBatch {
    pub rows: usize,
    pub params_per_row: usize,
    pub values: Vec<RawValue>,
    pub text_arena: Vec<u8>,
    pub blobs: Vec<SendPacked>,
}

impl RawBatch {
    pub fn from_rows(rows: Array<Variant>, mode: BuildMode) -> Result<Self, BuildError> {
        let row_count = rows.len();
        let mut params_per_row = 0usize;
        let mut blob_count = 0usize;
        let mut text_capacity = 0usize;

        // First pass: validate shape, count blobs, estimate/count text bytes.
        for (index, row_variant) in rows.iter_shared().enumerate() {
            let row = row_variant
                .try_to::<Array<Variant>>()
                .map_err(|_| BuildError::InvalidRow)?;

            if index == 0 {
                params_per_row = row.len();
            } else if row.len() != params_per_row {
                return Err(BuildError::RaggedRows);
            }

            for value in row.iter_shared() {
                match value.get_type() {
                    VariantType::PACKED_BYTE_ARRAY => blob_count += 1,
                    VariantType::STRING => {
                        let text: GString = value.to();
                        text_capacity += match mode {
                            BuildMode::Exact => {
                                text.chars().iter().map(|ch| ch.len_utf8()).sum::<usize>()
                            }
                            BuildMode::LowerBound | BuildMode::Upper4x => {
                                text.len() as usize
                            }
                        };
                    }
                    VariantType::INT
                    | VariantType::FLOAT
                    | VariantType::BOOL
                    | VariantType::NIL => {}
                    ty => return Err(BuildError::Unsupported(ty)),
                }
            }
        }

        let arena_capacity = match mode {
            BuildMode::Upper4x => text_capacity.saturating_mul(4),
            BuildMode::LowerBound | BuildMode::Exact => text_capacity,
        };

        let mut batch = Self {
            rows: row_count,
            params_per_row,
            values: Vec::with_capacity(row_count.saturating_mul(params_per_row)),
            text_arena: Vec::with_capacity(arena_capacity),
            blobs: Vec::with_capacity(blob_count),
        };

        // Second pass: fill values and encode text into the shared arena.
        for row_variant in rows.iter_shared() {
            let row = row_variant
                .try_to::<Array<Variant>>()
                .map_err(|_| BuildError::InvalidRow)?;

            for value in row.iter_shared() {
                let raw = match value.get_type() {
                    VariantType::NIL => RawValue::Null,
                    VariantType::INT => RawValue::Int(value.to()),
                    VariantType::FLOAT => RawValue::Real(value.to()),
                    VariantType::BOOL => RawValue::Int(value.to::<bool>() as i64),
                    VariantType::STRING => {
                        let text: GString = value.to();
                        let start = batch.text_arena.len();
                        for ch in text.chars().iter() {
                            let mut buffer = [0u8; 4];
                            let encoded = ch.encode_utf8(&mut buffer);
                            batch.text_arena.extend_from_slice(encoded.as_bytes());
                        }
                        RawValue::Text {
                            start,
                            len: batch.text_arena.len() - start,
                        }
                    }
                    VariantType::PACKED_BYTE_ARRAY => {
                        let bytes: PackedByteArray = value.to();
                        let index = batch.blobs.len() as u32;
                        batch.blobs.push(SendPacked(bytes));
                        RawValue::Blob(index)
                    }
                    ty => return Err(BuildError::Unsupported(ty)),
                };
                batch.values.push(raw);
            }
        }

        Ok(batch)
    }

    pub fn arena_len(&self) -> usize {
        self.text_arena.len()
    }
}
