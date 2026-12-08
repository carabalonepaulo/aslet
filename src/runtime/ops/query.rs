use godot::builtin::Array;
use godot::meta::ToGodot;
use rusqlite::ffi;
use slab::Slab;

use crate::error::Error;
use crate::runtime::protocol::{GodotFlatRows, GodotRows, SendParams};
use crate::runtime::session::{ConnState, get_conn_mut};
use crate::sqlite::bind::{TextArena, bind_row, check_param_count};
use crate::sqlite::statement::ResetGuard;

pub fn exec(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
    query: String,
    params: SendParams,
) -> Result<i64, Error> {
    let conn = get_conn_mut(conn_pool, conn_id)?;
    let stmt = conn.prepare(&query)?;
    check_param_count(stmt, params.values.len())?;

    let mut arena = TextArena::new();
    arena.encode_row(&params.values);
    let mut cursor = 0usize;
    let mut guard = ResetGuard::new(stmt);

    let result: Result<i64, Error> = (|| {
        bind_row(&mut guard, &params.values, &arena, &mut cursor)?;
        match guard.step()? {
            ffi::SQLITE_ROW => Err(rusqlite::Error::ExecuteReturnedResults.into()),
            _ => Ok(guard.changes()),
        }
    })();

    guard.finish(result)
}

pub fn fetch(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
    query: String,
    params: SendParams,
) -> Result<GodotRows, Error> {
    let conn = get_conn_mut(conn_pool, conn_id)?;
    let stmt = conn.prepare(&query)?;
    check_param_count(stmt, params.values.len())?;
    let columns = stmt.column_names();

    let mut arena = TextArena::new();
    arena.encode_row(&params.values);
    let mut cursor = 0usize;
    let mut guard = ResetGuard::new(stmt);

    let result: Result<Array<godot::builtin::Variant>, Error> = (|| {
        bind_row(&mut guard, &params.values, &arena, &mut cursor)?;
        let mut rows = Array::new();
        let mut values = Vec::with_capacity(guard.column_count());
        loop {
            match guard.step()? {
                ffi::SQLITE_ROW => rows.push(&guard.row_from(&mut values).to_variant()),
                _ => break,
            }
        }
        Ok(rows)
    })();

    match guard.finish(result) {
        Ok(rows) => Ok(GodotRows { rows, columns }),
        Err(err) => Err(err),
    }
}

pub fn fetch_flat(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
    query: String,
    params: SendParams,
) -> Result<GodotFlatRows, Error> {
    let conn = get_conn_mut(conn_pool, conn_id)?;
    let stmt = conn.prepare(&query)?;
    check_param_count(stmt, params.values.len())?;
    let columns = stmt.column_names();
    let width = stmt.column_count();

    let mut arena = TextArena::new();
    arena.encode_row(&params.values);
    let mut cursor = 0usize;
    let mut guard = ResetGuard::new(stmt);

    let result: Result<Vec<godot::builtin::Variant>, Error> = (|| {
        bind_row(&mut guard, &params.values, &arena, &mut cursor)?;
        let mut values = Vec::new();
        loop {
            match guard.step()? {
                ffi::SQLITE_ROW => guard.push_row_values(&mut values),
                _ => break,
            }
        }
        Ok(values)
    })();

    match guard.finish(result) {
        Ok(values) => Ok(GodotFlatRows {
            values: Array::from(values.as_slice()),
            columns,
            width,
        }),
        Err(err) => Err(err),
    }
}
