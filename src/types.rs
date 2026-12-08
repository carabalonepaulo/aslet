use godot::{
    builtin::{Array, GString, PackedByteArray, PackedStringArray, Variant, VariantType},
    meta::ToGodot,
    prelude::*,
};
use rusqlite::{
    ToSql,
    types::{ToSqlOutput, ValueRef},
};

use crate::error::InternalError;

/// Parameter values, validated on the main thread before dispatch.
#[derive(Debug)]
pub enum Value {
    Int(i64),
    Number(f64),
    /// Parameter text: converted to UTF-8 on the main thread before dispatch.
    String(String),
    Blob(PackedByteArray),
    Null,
}

// SAFETY: the value is moved to exactly one worker thread. PackedByteArray uses
// atomic COW references; the original may be mutated safely.
unsafe impl Send for Value {}

impl ToSql for Value {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok(match self {
            Value::Int(v) => ToSqlOutput::from(*v),
            Value::Number(v) => ToSqlOutput::from(*v),
            Value::String(v) => ToSqlOutput::from(v.as_str()),
            Value::Blob(v) => ToSqlOutput::Borrowed(ValueRef::Blob(v.as_slice())),
            Value::Null => ToSqlOutput::Owned(rusqlite::types::Value::Null),
        })
    }
}

impl TryFrom<Variant> for Value {
    type Error = InternalError;

    fn try_from(value: Variant) -> Result<Self, Self::Error> {
        match value.get_type() {
            VariantType::INT => Ok(Value::Int(value.to())),
            VariantType::FLOAT => Ok(Value::Number(value.to())),
            VariantType::BOOL => Ok(Value::Int(value.to::<bool>() as i64)),
            VariantType::STRING => Ok(Value::String(value.to::<String>())),
            VariantType::PACKED_BYTE_ARRAY => Ok(Value::Blob(value.to::<PackedByteArray>())),
            VariantType::NIL => Ok(Value::Null),
            ty => Err(InternalError::UnsupportedVariantType(ty)),
        }
    }
}

/// Result rows materialized as Godot values on the worker.
///
/// The worker builds the final `Array[Array[Variant]]` and `PackedStringArray`
/// and sends them to the main thread once, so the main thread does not walk the
/// result again.
#[derive(Debug)]
pub struct GodotRows {
    pub rows: VarArray,
    pub columns: PackedStringArray,
}

// SAFETY: the value is built on the worker and moved to the main thread exactly
// once. Godot's arrays and strings are copy-on-write with atomic reference
// counts and are not touched by two threads at the same time.
unsafe impl Send for GodotRows {}

/// Converts one SQLite row directly into a Godot array.
pub fn godot_row(row: &rusqlite::Row<'_>) -> VarArray {
    let mut out = VarArray::new();
    for index in 0..row.as_ref().column_count() {
        let value: Variant = match row.get_ref(index).unwrap() {
            ValueRef::Null => Variant::nil(),
            ValueRef::Integer(v) => v.to_variant(),
            ValueRef::Real(v) => v.to_variant(),
            ValueRef::Text(v) => GString::from(String::from_utf8_lossy(v).as_ref()).to_variant(),
            ValueRef::Blob(v) => PackedByteArray::from(v).to_variant(),
        };
        out.push(&value);
    }
    out
}

/// Builds the `PackedStringArray` of column names on the worker.
pub fn godot_columns(names: &[&str]) -> PackedStringArray {
    let mut columns = PackedStringArray::new();
    columns.resize(names.len());
    for (index, name) in names.iter().enumerate() {
        columns[index] = GString::from(*name);
    }
    columns
}

/// One parameter row: the send-side representation.
#[derive(Debug)]
pub struct Row(Vec<Value>);

impl AsRef<[Value]> for Row {
    fn as_ref(&self) -> &[Value] {
        &self.0
    }
}

impl From<Array<Variant>> for Row {
    fn from(array: Array<Variant>) -> Self {
        let values = array
            .iter_shared()
            .filter_map(|v| Value::try_from(v).ok())
            .collect();
        Self(values)
    }
}

/// Parameter rows for a batch call.
#[derive(Debug)]
pub struct Rows(Vec<Row>);

impl AsRef<[Row]> for Rows {
    fn as_ref(&self) -> &[Row] {
        &self.0
    }
}

impl Rows {
    /// Converts an array of parameter rows, rejecting malformed input.
    ///
    /// This does not silently drop rows or values. `batch_fetch` uses it so a
    /// bad parameter is reported instead of changing the statement's parameter
    /// count.
    pub fn try_from_array(rows: Array<Variant>) -> Result<Self, InternalError> {
        let mut out = Vec::with_capacity(rows.len());
        for row in rows.iter_shared() {
            let row = row
                .try_to::<Array<Variant>>()
                .map_err(|_| InternalError::InvalidBatch)?;
            let mut values = Vec::with_capacity(row.len());
            for value in row.iter_shared() {
                values.push(Value::try_from(value)?);
            }
            out.push(Row(values));
        }
        Ok(Self(out))
    }
}
