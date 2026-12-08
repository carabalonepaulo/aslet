//! Raw statement layer for the SQLite hot path.
//!
//! Parameters reach the worker as Godot values. Text is encoded once into a
//! reusable arena and bound with `SQLITE_STATIC`; blobs bind directly from their
//! copy-on-write `PackedByteArray`; numbers are copied by value.

use std::ffi::{CStr, CString, c_char, c_int};
use std::ptr;
use std::time::Instant;

use godot::builtin::{GString, PackedByteArray, PackedStringArray, Variant, VariantType};
use godot::prelude::*;
use rusqlite::{Connection, ffi};

use crate::error::{Error, InternalError};

/// A prepared statement owned by the worker.
pub struct RawStmt {
    ptr: *mut ffi::sqlite3_stmt,
    db: *mut ffi::sqlite3,
}

impl RawStmt {
    pub fn prepare(db: *mut ffi::sqlite3, sql: &str) -> Result<Self, Error> {
        let sql = CString::new(sql).map_err(|_| InternalError::Unreachable)?;
        let mut ptr = ptr::null_mut();
        let rc = unsafe {
            ffi::sqlite3_prepare_v3(
                db,
                sql.as_ptr(),
                -1,
                ffi::SQLITE_PREPARE_PERSISTENT,
                &mut ptr,
                ptr::null_mut(),
            )
        };
        if rc != ffi::SQLITE_OK {
            return Err(sqlite_error(db, rc).into());
        }
        Ok(Self { ptr, db })
    }

    pub fn param_count(&self) -> usize {
        unsafe { ffi::sqlite3_bind_parameter_count(self.ptr) as usize }
    }

    pub fn column_count(&self) -> usize {
        unsafe { ffi::sqlite3_column_count(self.ptr) as usize }
    }

    pub fn column_names(&self) -> PackedStringArray {
        let count = self.column_count();
        let mut columns = PackedStringArray::new();
        columns.resize(count);
        for index in 0..count {
            let name = unsafe { ffi::sqlite3_column_name(self.ptr, index as c_int) };
            if !name.is_null() {
                let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
                columns[index] = GString::from(name.as_ref());
            }
        }
        columns
    }

    pub fn bind(
        &mut self,
        index: usize,
        value: &Variant,
        text: Option<(&[u8], usize)>,
    ) -> Result<(), Error> {
        let index = index as c_int;
        let rc = match value.get_type() {
            VariantType::NIL => unsafe { ffi::sqlite3_bind_null(self.ptr, index) },
            VariantType::BOOL => unsafe {
                ffi::sqlite3_bind_int64(self.ptr, index, value.to::<bool>() as i64)
            },
            VariantType::INT => unsafe {
                ffi::sqlite3_bind_int64(self.ptr, index, value.to::<i64>())
            },
            VariantType::FLOAT => unsafe {
                ffi::sqlite3_bind_double(self.ptr, index, value.to::<f64>())
            },
            VariantType::STRING => {
                let (bytes, len) = text.expect("text was encoded before binding");
                let pointer: *const c_char = if bytes.is_empty() {
                    c"".as_ptr()
                } else {
                    bytes.as_ptr().cast()
                };
                unsafe {
                    ffi::sqlite3_bind_text64(
                        self.ptr,
                        index,
                        pointer,
                        len as u64,
                        ffi::SQLITE_STATIC(),
                        ffi::SQLITE_UTF8 as u8,
                    )
                }
            }
            VariantType::PACKED_BYTE_ARRAY => {
                let bytes: PackedByteArray = value.to();
                let slice = bytes.as_slice();
                if slice.is_empty() {
                    unsafe { ffi::sqlite3_bind_zeroblob64(self.ptr, index, 0) }
                } else {
                    unsafe {
                        ffi::sqlite3_bind_blob64(
                            self.ptr,
                            index,
                            slice.as_ptr().cast(),
                            slice.len() as u64,
                            ffi::SQLITE_STATIC(),
                        )
                    }
                }
            }
            ty => return Err(InternalError::UnsupportedVariantType(ty).into()),
        };
        if rc != ffi::SQLITE_OK {
            return Err(sqlite_error(self.db, rc).into());
        }
        Ok(())
    }

    pub fn step(&mut self) -> Result<c_int, Error> {
        let rc = unsafe { ffi::sqlite3_step(self.ptr) };
        if rc == ffi::SQLITE_ROW || rc == ffi::SQLITE_DONE {
            Ok(rc)
        } else {
            Err(sqlite_error(self.db, rc).into())
        }
    }

    pub fn reset(&mut self) -> Result<(), Error> {
        let rc = unsafe { ffi::sqlite3_reset(self.ptr) };
        if rc == ffi::SQLITE_OK {
            Ok(())
        } else {
            Err(sqlite_error(self.db, rc).into())
        }
    }

    pub fn clear_bindings(&mut self) {
        unsafe { ffi::sqlite3_clear_bindings(self.ptr) };
    }

    pub fn changes(&self) -> i64 {
        unsafe { ffi::sqlite3_changes64(self.db) }
    }

    pub fn column_type(&self, index: usize) -> c_int {
        unsafe { ffi::sqlite3_column_type(self.ptr, index as c_int) }
    }

    pub fn column_int64(&self, index: usize) -> i64 {
        unsafe { ffi::sqlite3_column_int64(self.ptr, index as c_int) }
    }

    pub fn column_double(&self, index: usize) -> f64 {
        unsafe { ffi::sqlite3_column_double(self.ptr, index as c_int) }
    }

    pub fn column_text(&self, index: usize) -> &[u8] {
        let index = index as c_int;
        let pointer = unsafe { ffi::sqlite3_column_text(self.ptr, index) };
        let len = unsafe { ffi::sqlite3_column_bytes(self.ptr, index) } as usize;
        if pointer.is_null() || len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(pointer, len) }
        }
    }

    pub fn column_blob(&self, index: usize) -> &[u8] {
        let index = index as c_int;
        let pointer = unsafe { ffi::sqlite3_column_blob(self.ptr, index) } as *const u8;
        let len = unsafe { ffi::sqlite3_column_bytes(self.ptr, index) } as usize;
        if pointer.is_null() || len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(pointer, len) }
        }
    }

    /// Fills `values` with the current row and builds an `Array` from it.
    ///
    /// `values` is reused across rows, so this avoids one `Vec` allocation per
    /// row while using the bulk `Array::from(&[Variant])` constructor.
    pub fn row_from(&self, values: &mut Vec<Variant>) -> VarArray {
        values.clear();
        for index in 0..self.column_count() {
            values.push(self.column_value(index));
        }
        VarArray::from(values.as_slice())
    }

    fn column_value(&self, index: usize) -> Variant {
        match self.column_type(index) {
            ffi::SQLITE_INTEGER => self.column_int64(index).to_variant(),
            ffi::SQLITE_FLOAT => self.column_double(index).to_variant(),
            ffi::SQLITE_TEXT => {
                GString::from(String::from_utf8_lossy(self.column_text(index)).as_ref())
                    .to_variant()
            }
            ffi::SQLITE_BLOB => PackedByteArray::from(self.column_blob(index)).to_variant(),
            _ => Variant::nil(),
        }
    }
}

impl Drop for RawStmt {
    fn drop(&mut self) {
        unsafe { ffi::sqlite3_finalize(self.ptr) };
    }
}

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

/// Benchmark-only: measures the fetch loop with different amounts of result
/// materialization.
///
/// * 0 — step only, no column reads
/// * 1 — full `row()` conversion (`Array` + `GString` + `PackedByteArray`)
/// * 2 — scalars only (`sqlite3_column_int64/double`)
/// * 3 — text columns converted to `GString`; blobs skipped
/// * 4 — blob columns copied to `PackedByteArray`; text skipped
pub fn bench_fetch(path: &str, sql: &str, mode: i64, iterations: usize) -> VarDictionary {
    let mut out = VarDictionary::new();
    let conn = match Connection::open(path) {
        Ok(conn) => conn,
        Err(err) => {
            out.set("error", err.to_string());
            return out;
        }
    };
    let db = unsafe { conn.handle() };
    let mut stmt = match RawStmt::prepare(db, sql) {
        Ok(stmt) => stmt,
        Err(err) => {
            out.set("error", err.to_string());
            return out;
        }
    };

    let columns = stmt.column_count();
    let mut rows = 0i64;
    let mut checksum = 0i64;
    let mut values: Vec<Variant> = Vec::with_capacity(columns);
    let start = Instant::now();

    for _ in 0..iterations {
        loop {
            match stmt.step() {
                Ok(ffi::SQLITE_ROW) => {
                    rows += 1;
                    match mode {
                        1 => {
                            let row = stmt.row_from(&mut values);
                            checksum += row.len() as i64;
                        }
                        2 => {
                            for index in 0..columns {
                                match stmt.column_type(index) {
                                    ffi::SQLITE_INTEGER => checksum += stmt.column_int64(index),
                                    ffi::SQLITE_FLOAT => {
                                        checksum += stmt.column_double(index) as i64
                                    }
                                    _ => {}
                                }
                            }
                        }
                        3 => {
                            for index in 0..columns {
                                match stmt.column_type(index) {
                                    ffi::SQLITE_TEXT => {
                                        let text = GString::from(
                                            String::from_utf8_lossy(stmt.column_text(index))
                                                .as_ref(),
                                        );
                                        checksum += text.len() as i64;
                                    }
                                    ffi::SQLITE_INTEGER => checksum += stmt.column_int64(index),
                                    ffi::SQLITE_FLOAT => {
                                        checksum += stmt.column_double(index) as i64
                                    }
                                    _ => {}
                                }
                            }
                        }
                        4 => {
                            for index in 0..columns {
                                match stmt.column_type(index) {
                                    ffi::SQLITE_BLOB => {
                                        let bytes = PackedByteArray::from(stmt.column_blob(index));
                                        checksum += bytes.len() as i64;
                                    }
                                    ffi::SQLITE_INTEGER => checksum += stmt.column_int64(index),
                                    ffi::SQLITE_FLOAT => {
                                        checksum += stmt.column_double(index) as i64
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Ok(_) => break,
                Err(err) => {
                    out.set("error", err.to_string());
                    return out;
                }
            }
        }
        let _ = stmt.reset();
        stmt.clear_bindings();
    }

    out.set("us", start.elapsed().as_micros() as i64);
    out.set("rows", rows);
    out.set("checksum", checksum);
    out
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
