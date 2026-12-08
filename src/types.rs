use std::cell::OnceCell;

use godot::{
    builtin::{Array, GString, PackedByteArray, Variant, VariantType},
    meta::{ByValue, ToGodot},
    prelude::*,
};
use rusqlite::{
    ToSql,
    types::{ToSqlOutput, ValueRef},
};

use crate::error::InternalError;

#[derive(Debug)]
pub struct Columns(Vec<String>);

impl From<Vec<String>> for Columns {
    fn from(value: Vec<String>) -> Self {
        Self(value)
    }
}

impl GodotConvert for Columns {
    type Via = PackedStringArray;
}

impl ToGodot for Columns {
    type Pass = ByValue;

    fn to_godot(&self) -> PackedStringArray {
        let mut array = PackedStringArray::new();
        array.resize(self.0.len());
        for (i, value) in self.0.iter().enumerate() {
            array[i] = value.to_godot();
        }
        array
    }
}

#[derive(Debug)]
pub enum Value {
    Int(i64),
    Number(f64),
    /// Parameter text: converted to UTF-8 on the main thread before dispatch.
    String(String),
    /// Result text: kept as a Godot string and converted lazily when bound or
    /// wrapped in a Variant.
    Text {
        text: GString,
        utf8: OnceCell<Vec<u8>>,
    },
    Blob(PackedByteArray),
    Null,
}

// SAFETY: the value is moved to exactly one worker thread. PackedByteArray and
// GString use atomic COW references; the original may be mutated safely.
unsafe impl Send for Value {}

impl GodotConvert for Value {
    type Via = Variant;
}

impl ToGodot for Value {
    type Pass = ByValue;

    fn to_godot(&self) -> Variant {
        match self {
            Value::Int(v) => Variant::from(*v),
            Value::Number(v) => Variant::from(*v),
            Value::String(v) => Variant::from(v.as_str()),
            Value::Text { text, .. } => text.to_variant(),
            Value::Blob(v) => v.clone().to_variant(),
            Value::Null => Variant::nil(),
        }
    }
}

impl ToSql for Value {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok(match self {
            Value::Int(v) => ToSqlOutput::from(*v),
            Value::Number(v) => ToSqlOutput::from(*v),
            Value::String(v) => ToSqlOutput::from(v.as_str()),
            Value::Text { text, utf8 } => {
                let bytes = utf8.get_or_init(|| text.to_string().into_bytes());
                ToSqlOutput::Borrowed(ValueRef::Text(bytes.as_slice()))
            }
            Value::Blob(v) => ToSqlOutput::Borrowed(ValueRef::Blob(v.as_slice())),
            Value::Null => ToSqlOutput::Owned(rusqlite::types::Value::Null),
        })
    }
}

impl<'a> From<ValueRef<'a>> for Value {
    fn from(value: ValueRef<'a>) -> Self {
        match value {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(v) => Value::Int(v),
            ValueRef::Real(v) => Value::Number(v),
            ValueRef::Text(v) => {
                let text = String::from_utf8_lossy(v);
                Value::Text {
                    text: GString::from(text.as_ref()),
                    utf8: OnceCell::new(),
                }
            }
            ValueRef::Blob(v) => Value::Blob(PackedByteArray::from(v)),
        }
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

#[derive(Debug)]
pub struct Row(Vec<Value>);

impl AsRef<[Value]> for Row {
    fn as_ref(&self) -> &[Value] {
        &self.0
    }
}

impl GodotConvert for Row {
    type Via = Array<Variant>;
}

impl ToGodot for Row {
    type Pass = ByValue;

    fn to_godot(&self) -> VarArray {
        let mut row = VarArray::new();
        for value in self.0.iter() {
            row.push(&value.to_variant());
        }
        row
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

impl From<Vec<Value>> for Row {
    fn from(value: Vec<Value>) -> Self {
        Self(value)
    }
}

impl<'a> From<&'a rusqlite::Row<'_>> for Row {
    fn from(value: &'a rusqlite::Row) -> Self {
        Row((0..value.as_ref().column_count())
            .map(|i| Value::from(value.get_ref(i).unwrap()))
            .collect())
    }
}

#[derive(Debug)]
pub struct Rows(Vec<Row>);

impl AsRef<[Row]> for Rows {
    fn as_ref(&self) -> &[Row] {
        &self.0
    }
}

impl GodotConvert for Rows {
    type Via = Array<Variant>;
}

impl ToGodot for Rows {
    type Pass = ByValue;

    fn to_godot(&self) -> VarArray {
        let mut rows = VarArray::new();
        for row in self.0.iter() {
            rows.push(&row.to_variant());
        }
        rows
    }
}

impl From<Vec<Vec<Value>>> for Rows {
    fn from(value: Vec<Vec<Value>>) -> Self {
        Self(value.into_iter().map(Row).collect())
    }
}

impl From<Vec<Row>> for Rows {
    fn from(value: Vec<Row>) -> Self {
        Self(value)
    }
}

impl From<Array<Variant>> for Rows {
    fn from(rows: Array<Variant>) -> Self {
        Self(
            rows.iter_shared()
                .filter_map(|row| row.try_to::<Array<Variant>>().ok().map(Row::from))
                .collect(),
        )
    }
}

impl Rows {
    /// Converts an array of parameter rows, rejecting malformed input.
    ///
    /// Unlike [`From<Array<Variant>>`], this does not silently drop rows or
    /// values. `batch_fetch` uses it so a bad parameter is reported instead of
    /// changing the statement's parameter count.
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
