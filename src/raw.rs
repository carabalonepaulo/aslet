//! Raw parameter batches for the SQLite hot path.
//!
//! The batch is built on the main thread as one flat value array plus one UTF-8
//! arena. Text is converted once (Godot strings are UTF-32, SQLite text is
//! UTF-8/UTF-16); blobs keep a COW `PackedByteArray` handle. The worker binds
//! text/blob with `SQLITE_STATIC` and no extra copies.

use std::ffi::{CStr, CString, c_char, c_int};
use std::fmt;
use std::ptr;
use std::time::Instant;

use godot::builtin::{Array, GString, PackedByteArray, Variant, VariantType};
use rusqlite::{Connection, ffi};

use crate::error::{Error, InternalError};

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

impl From<BuildError> for InternalError {
    fn from(value: BuildError) -> Self {
        match value {
            BuildError::Unsupported(ty) => InternalError::UnsupportedVariantType(ty),
            BuildError::InvalidRow | BuildError::RaggedRows => InternalError::InvalidBatch,
        }
    }
}

impl From<BuildError> for Error {
    fn from(value: BuildError) -> Self {
        Self::Internal(value.into())
    }
}

#[derive(Debug)]
pub enum RawValue {
    Null,
    Int(i64),
    Real(f64),
    Text { start: usize, len: usize },
    Blob(u32),
}

#[derive(Debug)]
pub struct RawBatch {
    pub rows: usize,
    pub params_per_row: usize,
    pub values: Vec<RawValue>,
    pub text_arena: Vec<u8>,
    pub blobs: Vec<PackedByteArray>,
}

// SAFETY: the batch is moved to exactly one worker thread. PackedByteArray uses
// atomic COW references; the original may be mutated safely.
unsafe impl Send for RawBatch {}

impl RawBatch {
    pub fn from_rows(rows: Array<Variant>) -> Result<Self, BuildError> {
        let row_count = rows.len();
        let mut params_per_row = 0usize;
        let mut blob_count = 0usize;
        let mut text_capacity = 0usize;

        // First pass: validate shape, count blobs, lower-bound text size.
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
                        // Codepoints, not bytes. Exact for ASCII; Unicode may
                        // grow the arena once during encoding.
                        text_capacity += text.len();
                    }
                    VariantType::INT
                    | VariantType::FLOAT
                    | VariantType::BOOL
                    | VariantType::NIL => {}
                    ty => return Err(BuildError::Unsupported(ty)),
                }
            }
        }

        let mut batch = Self {
            rows: row_count,
            params_per_row,
            values: Vec::with_capacity(row_count.saturating_mul(params_per_row)),
            text_arena: Vec::with_capacity(text_capacity),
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
                        batch.blobs.push(bytes);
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

/// Benchmark-only: measure binding a blob with `SQLITE_STATIC` or
/// `SQLITE_TRANSIENT`.
///
/// `read_bytes = false` runs `select length(?1)`, which SQLite answers without
/// touching the blob data, isolating the bind cost. `read_bytes = true` runs
/// `select count(*) from blob_compare where data = ?1` against a one-row table,
/// so SQLite must actually read and compare the bound bytes.
pub fn bench_bind_blob(
    blob: &PackedByteArray,
    iterations: usize,
    transient: bool,
    read_bytes: bool,
) -> i64 {
    let conn = match Connection::open_in_memory() {
        Ok(conn) => conn,
        Err(_) => return -1,
    };
    if read_bytes {
        if conn
            .execute_batch("create table blob_compare (data blob not null);")
            .is_err()
        {
            return -1;
        }
        if conn
            .execute(
                "insert into blob_compare (data) values (?1)",
                [blob.as_slice()],
            )
            .is_err()
        {
            return -1;
        }
    }

    let sql = if read_bytes {
        c"select count(*) from blob_compare where data = ?1"
    } else {
        c"select length(?1)"
    };
    let db = unsafe { conn.handle() };
    let mut stmt = ptr::null_mut();
    let rc =
        unsafe { ffi::sqlite3_prepare_v3(db, sql.as_ptr(), -1, 0, &mut stmt, ptr::null_mut()) };
    if rc != ffi::SQLITE_OK {
        return -1;
    }
    let _stmt = StmtGuard(stmt);

    let bytes = blob.as_slice();
    let expected = if read_bytes { 1 } else { bytes.len() as i64 };
    let destructor = if transient {
        ffi::SQLITE_TRANSIENT()
    } else {
        ffi::SQLITE_STATIC()
    };
    let start = Instant::now();
    for _ in 0..iterations {
        let rc = if bytes.is_empty() {
            unsafe { ffi::sqlite3_bind_zeroblob64(stmt, 1, 0) }
        } else {
            unsafe {
                ffi::sqlite3_bind_blob64(
                    stmt,
                    1,
                    bytes.as_ptr().cast(),
                    bytes.len() as u64,
                    destructor,
                )
            }
        };
        if rc != ffi::SQLITE_OK {
            return -1;
        }
        if unsafe { ffi::sqlite3_step(stmt) } != ffi::SQLITE_ROW {
            return -1;
        }
        let value = unsafe { ffi::sqlite3_column_int64(stmt, 0) };
        if value != expected {
            return -1;
        }
        if unsafe { ffi::sqlite3_reset(stmt) } != ffi::SQLITE_OK {
            return -1;
        }
        unsafe { ffi::sqlite3_clear_bindings(stmt) };
    }
    start.elapsed().as_micros() as i64
}

pub fn exec_batch(conn: &Connection, sql: &str, batch: &RawBatch) -> rusqlite::Result<i64> {
    let db = unsafe { conn.handle() };
    if db.is_null() {
        return Err(rusqlite::Error::InvalidQuery);
    }

    let sql_c = CString::new(sql).map_err(rusqlite::Error::NulError)?;
    let rc = unsafe {
        ffi::sqlite3_exec(
            db,
            c"BEGIN".as_ptr(),
            None,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if rc != ffi::SQLITE_OK {
        return Err(sqlite_error(db, rc));
    }
    let mut tx = TxGuard { db, active: true };

    let mut stmt = ptr::null_mut();
    let rc =
        unsafe { ffi::sqlite3_prepare_v3(db, sql_c.as_ptr(), -1, 0, &mut stmt, ptr::null_mut()) };
    if rc != ffi::SQLITE_OK {
        return Err(sqlite_error(db, rc));
    }
    let _stmt = StmtGuard(stmt);

    let param_count = unsafe { ffi::sqlite3_bind_parameter_count(stmt) } as usize;
    if param_count != batch.params_per_row {
        return Err(rusqlite::Error::InvalidParameterCount(
            batch.params_per_row,
            param_count,
        ));
    }
    let expected_values = batch.rows.saturating_mul(batch.params_per_row);
    if batch.values.len() != expected_values {
        return Err(rusqlite::Error::InvalidParameterCount(
            batch.values.len(),
            expected_values,
        ));
    }

    let mut affected = 0i64;
    for row in 0..batch.rows {
        let base = row * batch.params_per_row;
        for column in 0..batch.params_per_row {
            let index = (column + 1) as c_int;
            let rc = bind_value(stmt, index, &batch.values[base + column], batch);
            if rc != ffi::SQLITE_OK {
                return Err(sqlite_error(db, rc));
            }
        }

        let rc = unsafe { ffi::sqlite3_step(stmt) };
        if rc == ffi::SQLITE_ROW {
            return Err(rusqlite::Error::ExecuteReturnedResults);
        }
        if rc != ffi::SQLITE_DONE {
            return Err(sqlite_error(db, rc));
        }

        affected += unsafe { ffi::sqlite3_changes64(db) };

        let rc = unsafe { ffi::sqlite3_reset(stmt) };
        if rc != ffi::SQLITE_OK {
            return Err(sqlite_error(db, rc));
        }
        unsafe { ffi::sqlite3_clear_bindings(stmt) };
    }

    tx.commit()?;
    Ok(affected)
}

fn bind_value(
    stmt: *mut ffi::sqlite3_stmt,
    index: c_int,
    value: &RawValue,
    batch: &RawBatch,
) -> c_int {
    match value {
        RawValue::Null => unsafe { ffi::sqlite3_bind_null(stmt, index) },
        RawValue::Int(v) => unsafe { ffi::sqlite3_bind_int64(stmt, index, *v) },
        RawValue::Real(v) => unsafe { ffi::sqlite3_bind_double(stmt, index, *v) },
        RawValue::Text { start, len } => {
            let text = &batch.text_arena[*start..*start + *len];
            let pointer: *const c_char = if text.is_empty() {
                c"".as_ptr()
            } else {
                text.as_ptr().cast()
            };
            unsafe {
                ffi::sqlite3_bind_text64(
                    stmt,
                    index,
                    pointer,
                    *len as u64,
                    ffi::SQLITE_STATIC(),
                    ffi::SQLITE_UTF8 as u8,
                )
            }
        }
        RawValue::Blob(blob_index) => {
            let bytes = batch.blobs[*blob_index as usize].as_slice();
            if bytes.is_empty() {
                unsafe { ffi::sqlite3_bind_zeroblob64(stmt, index, 0) }
            } else {
                unsafe {
                    ffi::sqlite3_bind_blob64(
                        stmt,
                        index,
                        bytes.as_ptr().cast(),
                        bytes.len() as u64,
                        ffi::SQLITE_STATIC(),
                    )
                }
            }
        }
    }
}

fn sqlite_error(db: *mut ffi::sqlite3, fallback: c_int) -> rusqlite::Error {
    let extended = unsafe { ffi::sqlite3_extended_errcode(db) };
    let code = if extended != 0 { extended } else { fallback };
    let message = unsafe { CStr::from_ptr(ffi::sqlite3_errmsg(db)) }
        .to_string_lossy()
        .into_owned();
    rusqlite::Error::SqliteFailure(
        ffi::Error::new(code),
        if message.is_empty() {
            None
        } else {
            Some(message)
        },
    )
}

struct StmtGuard(*mut ffi::sqlite3_stmt);

impl Drop for StmtGuard {
    fn drop(&mut self) {
        unsafe {
            ffi::sqlite3_finalize(self.0);
        }
    }
}

struct TxGuard {
    db: *mut ffi::sqlite3,
    active: bool,
}

impl TxGuard {
    fn commit(&mut self) -> rusqlite::Result<()> {
        let rc = unsafe {
            ffi::sqlite3_exec(
                self.db,
                c"COMMIT".as_ptr(),
                None,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if rc != ffi::SQLITE_OK {
            return Err(sqlite_error(self.db, rc));
        }
        self.active = false;
        Ok(())
    }
}

impl Drop for TxGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                ffi::sqlite3_exec(
                    self.db,
                    c"ROLLBACK".as_ptr(),
                    None,
                    ptr::null_mut(),
                    ptr::null_mut(),
                );
            }
        }
    }
}
