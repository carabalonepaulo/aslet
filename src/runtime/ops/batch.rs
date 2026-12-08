use godot::builtin::Array;
use godot::meta::ToGodot;
use rusqlite::ffi;
use slab::Slab;

use crate::error::{Error, InternalError};
use crate::runtime::protocol::{GodotRows, SendRows};
use crate::runtime::session::{ConnState, get_conn_mut};
use crate::sqlite::bind::{TextArena, bind_row, check_param_count};

pub fn exec_batch(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
    query: String,
    rows: SendRows,
) -> Result<i64, Error> {
    let conn = get_conn_mut(conn_pool, conn_id)?;
    // One transaction for the whole batch.
    conn.conn.execute_batch("BEGIN")?;
    let result = exec_batch_inner(conn, &query, &rows);

    match result {
        Ok(value) => {
            conn.conn.execute_batch("COMMIT")?;
            Ok(value)
        }
        Err(err) => {
            let _ = conn.conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

fn exec_batch_inner(conn: &mut ConnState, query: &str, rows: &SendRows) -> Result<i64, Error> {
    let stmt = conn.prepare(query)?;

    let mut arena = TextArena::new();
    let mut affected = 0i64;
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

        let start = arena.len();
        arena.encode_row(&row);
        let mut cursor = start;
        let step_result: Result<i64, Error> = (|| {
            bind_row(stmt, &row, &arena, &mut cursor)?;
            match stmt.step()? {
                ffi::SQLITE_ROW => Err(rusqlite::Error::ExecuteReturnedResults.into()),
                _ => Ok(stmt.changes()),
            }
        })();

        let reset = stmt.reset();
        stmt.clear_bindings();
        match step_result {
            Ok(changes) => {
                reset?;
                affected += changes;
            }
            Err(err) => {
                let _ = reset;
                return Err(err);
            }
        }
    }

    Ok(affected)
}

pub fn batch_fetch(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
    query: String,
    rows: SendRows,
) -> Result<(GodotRows, Vec<i64>), Error> {
    let conn = get_conn_mut(conn_pool, conn_id)?;
    // One read transaction for the whole batch. Without it every statement
    // takes and releases a file lock, which dominates on Windows.
    conn.conn.execute_batch("SAVEPOINT aslet_batch_fetch;")?;
    let result = batch_fetch_inner(conn, &query, &rows);

    match result {
        Ok(value) => {
            conn.conn.execute_batch("RELEASE aslet_batch_fetch;")?;
            Ok(value)
        }
        Err(err) => {
            let _ = conn
                .conn
                .execute_batch("ROLLBACK TO aslet_batch_fetch; RELEASE aslet_batch_fetch;");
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

    let mut arena = TextArena::new();
    let mut result: Array<godot::builtin::Variant> = Array::new();
    let mut counts = Vec::with_capacity(rows.rows.len());
    let mut params_per_row: Option<usize> = None;
    let mut values = Vec::with_capacity(stmt.column_count());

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

        let start = arena.len();
        arena.encode_row(&row);
        let mut cursor = start;
        let step_result: Result<i64, Error> = (|| {
            bind_row(stmt, &row, &arena, &mut cursor)?;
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
            Ok(count)
        })();

        let reset = stmt.reset();
        stmt.clear_bindings();
        match step_result {
            Ok(count) => {
                reset?;
                counts.push(count);
            }
            Err(err) => {
                let _ = reset;
                return Err(err);
            }
        }
    }

    Ok((
        GodotRows {
            rows: result,
            columns,
        },
        counts,
    ))
}
