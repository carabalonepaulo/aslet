use std::ptr;
use std::time::Instant;

use godot::builtin::PackedByteArray;
use rusqlite::{Connection, ffi};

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

struct StmtGuard(*mut ffi::sqlite3_stmt);

impl Drop for StmtGuard {
    fn drop(&mut self) {
        unsafe {
            ffi::sqlite3_finalize(self.0);
        }
    }
}
