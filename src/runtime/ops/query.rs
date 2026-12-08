use godot::builtin::Array;
use godot::meta::ToGodot;
use rusqlite::ffi;
use slab::Slab;

use crate::error::Error;
use crate::runtime::protocol::{GodotRows, SendParams};
use crate::runtime::session::{ConnState, get_conn_mut};
use crate::sqlite::bind::{TextArena, bind_row, check_param_count};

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

    let result: Result<i64, Error> = (|| {
        bind_row(stmt, &params.values, &arena, &mut cursor)?;
        match stmt.step()? {
            ffi::SQLITE_ROW => Err(rusqlite::Error::ExecuteReturnedResults.into()),
            _ => Ok(stmt.changes()),
        }
    })();

    let reset = stmt.reset();
    stmt.clear_bindings();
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

    let result: Result<Array<godot::builtin::Variant>, Error> = (|| {
        bind_row(stmt, &params.values, &arena, &mut cursor)?;
        let mut rows = Array::new();
        let mut values = Vec::with_capacity(stmt.column_count());
        loop {
            match stmt.step()? {
                ffi::SQLITE_ROW => rows.push(&stmt.row_from(&mut values).to_variant()),
                _ => break,
            }
        }
        Ok(rows)
    })();

    let reset = stmt.reset();
    stmt.clear_bindings();
    match result {
        Ok(rows) => {
            reset?;
            Ok(GodotRows { rows, columns })
        }
        Err(err) => {
            let _ = reset;
            Err(err)
        }
    }
}
