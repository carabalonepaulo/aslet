//! Raw statement wrapper used by the worker.

use std::cell::OnceCell;
use std::ffi::{CStr, CString, c_char, c_int};
use std::ops::{Deref, DerefMut};
use std::ptr;

use godot::builtin::{GString, PackedByteArray, PackedStringArray, Variant, VariantType};
use godot::prelude::*;
use rusqlite::ffi;

use crate::error::{Error, InternalError};

use super::error::sqlite_error;

/// A prepared statement owned by the worker.
pub struct RawStmt {
    ptr: *mut ffi::sqlite3_stmt,
    db: *mut ffi::sqlite3,
    columns: OnceCell<PackedStringArray>,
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
        Ok(Self {
            ptr,
            db,
            columns: OnceCell::new(),
        })
    }

    pub fn param_count(&self) -> usize {
        unsafe { ffi::sqlite3_bind_parameter_count(self.ptr) as usize }
    }

    pub fn column_count(&self) -> usize {
        unsafe { ffi::sqlite3_column_count(self.ptr) as usize }
    }

    pub fn column_names(&self) -> PackedStringArray {
        self.columns
            .get_or_init(|| self.build_column_names())
            .clone()
    }

    fn build_column_names(&self) -> PackedStringArray {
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
        self.push_row_values(values);
        VarArray::from(values.as_slice())
    }

    /// Appends the current row's values to `out`, without building a row array.
    pub fn push_row_values(&self, out: &mut Vec<Variant>) {
        for index in 0..self.column_count() {
            out.push(self.column_value(index));
        }
    }

    /// Appends the current row's values directly to a Godot array.
    pub fn push_row_to_array(&self, out: &mut VarArray) {
        for index in 0..self.column_count() {
            out.push(&self.column_value(index));
        }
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

/// Resets and clears a statement when it goes out of scope.
///
/// `finish` propagates a reset error on the success path; `Drop` is the
/// fallback for early returns and ignores reset errors there.
pub struct ResetGuard<'a> {
    stmt: &'a mut RawStmt,
    armed: bool,
}

impl<'a> ResetGuard<'a> {
    pub fn new(stmt: &'a mut RawStmt) -> Self {
        Self { stmt, armed: true }
    }

    pub fn finish<T>(mut self, result: Result<T, Error>) -> Result<T, Error> {
        self.armed = false;
        let reset = self.stmt.reset();
        self.stmt.clear_bindings();
        match result {
            Ok(value) => {
                reset?;
                Ok(value)
            }
            Err(err) => {
                let _ = reset;
                Err(err)
            }
        }
    }
}

impl Deref for ResetGuard<'_> {
    type Target = RawStmt;

    fn deref(&self) -> &Self::Target {
        self.stmt
    }
}

impl DerefMut for ResetGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.stmt
    }
}

impl Drop for ResetGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.stmt.reset();
            self.stmt.clear_bindings();
        }
    }
}
