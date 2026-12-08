use std::ffi::{CStr, c_int};

use rusqlite::ffi;

pub(crate) fn sqlite_error(db: *mut ffi::sqlite3, fallback: c_int) -> rusqlite::Error {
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
