use std::time::Instant;

use godot::builtin::{GString, PackedByteArray, Variant};
use godot::prelude::*;
use rusqlite::{Connection, ffi};

use crate::sqlite::statement::RawStmt;

/// Benchmark-only: measures the fetch loop with different amounts of result
/// materialization.
///
/// * 0 — step only, no column reads
/// * 1 — full row conversion (`Array` + `GString` + `PackedByteArray`)
/// * 2 — scalars only (`sqlite3_column_int64/double`)
/// * 3 — text columns converted to `GString`; blobs skipped
/// * 4 — blob columns copied to `PackedByteArray`; text skipped
/// * 5 — flat `Vec<Variant>` then `Array::from`
/// * 6 — push values directly into a `VarArray`
/// * 7 — flat `Vec<Variant>` with a 1024-row capacity hint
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
        if matches!(mode, 5 | 6 | 7) {
            let mut flat: Vec<Variant> = if mode == 7 {
                Vec::with_capacity(columns.saturating_mul(1024))
            } else {
                Vec::new()
            };
            let mut array = VarArray::new();

            loop {
                match stmt.step() {
                    Ok(ffi::SQLITE_ROW) => {
                        rows += 1;
                        if mode == 6 {
                            stmt.push_row_to_array(&mut array);
                        } else {
                            stmt.push_row_values(&mut flat);
                        }
                    }
                    Ok(_) => break,
                    Err(err) => {
                        out.set("error", err.to_string());
                        return out;
                    }
                }
            }

            if mode == 6 {
                checksum += array.len() as i64;
            } else {
                checksum += VarArray::from(flat.as_slice()).len() as i64;
            }

            let _ = stmt.reset();
            stmt.clear_bindings();
            continue;
        }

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
