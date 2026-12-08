use godot::builtin::Array;
use godot::meta::ToGodot;
use rusqlite::ffi;
use slab::Slab;

use crate::error::{Error, InternalError};
use crate::runtime::ops::transaction::SavepointGuard;
use crate::runtime::protocol::{GodotFlatRows, GodotRows, SendRows};
use crate::runtime::session::{ConnState, get_conn_mut};
use crate::sqlite::bind::{TextArena, bind_row, check_param_count};
use crate::sqlite::statement::{RawStmt, ResetGuard};

pub fn exec_batch(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
    query: String,
    rows: SendRows,
) -> Result<i64, Error> {
    let conn = get_conn_mut(conn_pool, conn_id)?;
    let db = unsafe { conn.conn.handle() };
    let savepoint = SavepointGuard::begin(db, "aslet_batch_exec")?;
    let result = exec_batch_inner(conn, &query, &rows);

    match result {
        Ok(value) => {
            savepoint.release()?;
            Ok(value)
        }
        Err(err) => {
            drop(savepoint);
            Err(err)
        }
    }
}

fn exec_batch_inner(conn: &mut ConnState, query: &str, rows: &SendRows) -> Result<i64, Error> {
    let stmt = conn.prepare(query)?;
    let mut affected = 0i64;

    for_each_row(stmt, rows, |stmt| match stmt.step()? {
        ffi::SQLITE_ROW => Err(rusqlite::Error::ExecuteReturnedResults.into()),
        _ => {
            affected += stmt.changes();
            Ok(())
        }
    })?;

    Ok(affected)
}

pub fn batch_fetch(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
    query: String,
    rows: SendRows,
) -> Result<(GodotRows, Vec<i64>), Error> {
    let conn = get_conn_mut(conn_pool, conn_id)?;
    let db = unsafe { conn.conn.handle() };
    let savepoint = SavepointGuard::begin(db, "aslet_batch_fetch")?;
    let result = batch_fetch_inner(conn, &query, &rows);

    match result {
        Ok(value) => {
            savepoint.release()?;
            Ok(value)
        }
        Err(err) => {
            drop(savepoint);
            Err(err)
        }
    }
}

fn batch_fetch_inner(
    conn: &mut ConnState,
    query: &str,
    rows: &SendRows,
) -> Result<(GodotRows, Vec<i64>), Error> {
    let stmt = conn.prepare(query)?;
    let columns = stmt.column_names();
    let mut result: Array<godot::builtin::Variant> = Array::new();
    let mut counts = Vec::with_capacity(rows.rows.len());
    let mut values = Vec::with_capacity(stmt.column_count());

    for_each_row(stmt, rows, |stmt| {
        let mut count = 0i64;
        loop {
            match stmt.step()? {
                ffi::SQLITE_ROW => {
                    result.push(&stmt.row_from(&mut values).to_variant());
                    count += 1;
                }
                _ => break,
            }
        }
        counts.push(count);
        Ok(())
    })?;

    Ok((
        GodotRows {
            rows: result,
            columns,
        },
        counts,
    ))
}

pub fn batch_fetch_flat(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
    query: String,
    rows: SendRows,
) -> Result<(GodotFlatRows, Vec<i64>), Error> {
    let conn = get_conn_mut(conn_pool, conn_id)?;
    let db = unsafe { conn.conn.handle() };
    let savepoint = SavepointGuard::begin(db, "aslet_batch_fetch_flat")?;
    let result = batch_fetch_flat_inner(conn, &query, &rows);

    match result {
        Ok(value) => {
            savepoint.release()?;
            Ok(value)
        }
        Err(err) => {
            drop(savepoint);
            Err(err)
        }
    }
}

fn batch_fetch_flat_inner(
    conn: &mut ConnState,
    query: &str,
    rows: &SendRows,
) -> Result<(GodotFlatRows, Vec<i64>), Error> {
    let stmt = conn.prepare(query)?;
    let columns = stmt.column_names();
    let width = stmt.column_count();
    let mut values = Vec::new();
    let mut counts = Vec::with_capacity(rows.rows.len());

    for_each_row(stmt, rows, |stmt| {
        let mut count = 0i64;
        loop {
            match stmt.step()? {
                ffi::SQLITE_ROW => {
                    stmt.push_row_values(&mut values);
                    count += 1;
                }
                _ => break,
            }
        }
        counts.push(count);
        Ok(())
    })?;

    Ok((
        GodotFlatRows {
            values: Array::from(values.as_slice()),
            columns,
            width,
        },
        counts,
    ))
}

/// Runs the shared per-row protocol: validate shape, encode text, bind, reset.
///
/// The closure owns the operation-specific part (`step`, changes/rows). An
/// empty batch is validated against the statement's parameter count, so a
/// parameterized statement with no rows is an error just like `exec(sql, [])`.
fn for_each_row(
    stmt: &mut RawStmt,
    rows: &SendRows,
    mut step: impl FnMut(&mut RawStmt) -> Result<(), Error>,
) -> Result<(), Error> {
    if rows.rows.is_empty() {
        return check_param_count(stmt, 0);
    }

    let mut arena = TextArena::new();
    let mut params_per_row: Option<usize> = None;

    for row in rows.rows.iter_shared() {
        let row = row
            .try_to::<Array<godot::builtin::Variant>>()
            .map_err(|_| Error::from(InternalError::InvalidBatch))?;

        match params_per_row {
            None => {
                check_param_count(stmt, row.len())?;
                params_per_row = Some(row.len());
            }
            Some(expected) if row.len() != expected => {
                return Err(InternalError::InvalidBatch.into());
            }
            _ => {}
        }

        let mut cursor = arena.len();
        arena.encode_row(&row);

        let mut guard = ResetGuard::new(stmt);
        bind_row(&mut guard, &row, &arena, &mut cursor)?;
        step(&mut guard)?;
        guard.finish(Ok(()))?;
    }

    Ok(())
}
