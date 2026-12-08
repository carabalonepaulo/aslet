use std::collections::HashMap;

use crossbeam::channel::{Receiver, Sender};
use godot::{builtin::Array, global::printerr, meta::ToGodot};
use rusqlite::{Connection, OpenFlags, ffi};
use slab::Slab;

use crate::{
    api::transaction::TransactionState,
    backup::BackupState,
    db,
    error::{Error, InternalError},
    raw::{RawStmt, TextArena, bind_row, check_param_count},
    types::{GodotRows, SendParams, SendRows},
    worker::messages::{InputMessage, OutputMessage},
};

struct ConnState {
    // Declared before `conn` so statements are finalized before the database
    // connection is closed.
    stmts: HashMap<String, RawStmt>,
    conn: Connection,
}

impl ConnState {
    fn new(conn: Connection) -> Self {
        Self {
            stmts: HashMap::new(),
            conn,
        }
    }

    fn prepare(&mut self, sql: &str) -> Result<&mut RawStmt, Error> {
        if !self.stmts.contains_key(sql) {
            if self.stmts.len() >= 32 {
                self.stmts.clear();
            }
            let stmt = RawStmt::prepare(unsafe { self.conn.handle() }, sql)?;
            self.stmts.insert(sql.to_owned(), stmt);
        }
        Ok(self.stmts.get_mut(sql).expect("statement was inserted"))
    }
}

pub fn message_loop(input_receiver: Receiver<InputMessage>, output_sender: Sender<OutputMessage>) {
    let mut conn_pool: Slab<ConnState> = Slab::new();

    macro_rules! handle {
        ($task_ctx:ident, $task:expr, $output:expr) => {{
            if $task_ctx.is_canceled() {
                let _ = output_sender.send(OutputMessage::Canceled($task_ctx));
                continue;
            }

            let result = $task.map_err(Error::from);
            $task_ctx.done();
            if let Err(_) = output_sender.send($output($task_ctx, result)) {
                printerr(&["aslet instance was dropped prematurely".to_variant()]);
            }
        }};
    }

    for msg in input_receiver {
        match msg {
            InputMessage::Open(task_ctx, path) => {
                handle!(task_ctx, open(&mut conn_pool, path), OutputMessage::Open);
            }
            InputMessage::BeginTransaction(ctx, path) => {
                handle!(
                    ctx,
                    begin_transaction(&mut conn_pool, path),
                    OutputMessage::TransactionStarted
                );
            }
            InputMessage::Rollback(ctx, conn_id, state) => {
                handle!(
                    ctx,
                    rollback(&mut conn_pool, conn_id, state),
                    OutputMessage::TransactionRolledBack
                );
            }
            InputMessage::Commit(ctx, conn_id, state) => {
                handle!(
                    ctx,
                    commit(&mut conn_pool, conn_id, state),
                    OutputMessage::TransactionCommitted
                );
            }
            InputMessage::BatchExec(conn_id, ctx, query, rows) => {
                handle!(
                    ctx,
                    exec_batch(&mut conn_pool, conn_id, query, rows),
                    OutputMessage::Exec
                );
            }
            InputMessage::BatchFetch(conn_id, ctx, query, rows) => {
                handle!(
                    ctx,
                    batch_fetch(&mut conn_pool, conn_id, query, rows),
                    OutputMessage::BatchFetch
                );
            }
            InputMessage::Exec(conn_id, ctx, query, params) => {
                handle!(
                    ctx,
                    exec(&mut conn_pool, conn_id, query, params),
                    OutputMessage::Exec
                );
            }
            InputMessage::Fetch(conn_id, ctx, query, params) => {
                handle!(
                    ctx,
                    fetch(&mut conn_pool, conn_id, query, params),
                    OutputMessage::Fetch
                );
            }
            InputMessage::BeginBackup(ctx, request) => {
                handle!(
                    ctx,
                    BackupState::new(request).map_err(Error::from),
                    OutputMessage::Backup
                );
            }
            InputMessage::BackupStep(ctx, mut backup) => {
                handle!(
                    ctx,
                    backup.worker().step().map(|_| backup).map_err(Error::from),
                    OutputMessage::Backup
                );
            }
            InputMessage::CloseConn(conn_id) => {
                if let None = conn_pool.try_remove(conn_id) {
                    let err_msg = format!("can't close connection, invalid id {}", conn_id);
                    printerr(&[err_msg.to_variant()]);
                }
            }
            InputMessage::Quit => break,
        }
    }
}

fn get_conn(conn_pool: &Slab<ConnState>, conn_id: usize) -> Result<&ConnState, Error> {
    conn_pool
        .get(conn_id)
        .ok_or_else(|| InternalError::InvalidConnection(conn_id).into())
}

fn get_conn_mut(conn_pool: &mut Slab<ConnState>, conn_id: usize) -> Result<&mut ConnState, Error> {
    conn_pool
        .get_mut(conn_id)
        .ok_or_else(|| InternalError::InvalidConnection(conn_id).into())
}

fn open(conn_pool: &mut Slab<ConnState>, path: String) -> Result<(usize, String), Error> {
    let conn = db::open_conn(&path, OpenFlags::default())?;
    let conn_id = conn_pool.insert(ConnState::new(conn));
    Ok((conn_id, path))
}

fn begin_transaction(conn_pool: &mut Slab<ConnState>, path: String) -> Result<usize, Error> {
    let conn = db::open_conn(&path, OpenFlags::default())?;
    conn.execute("BEGIN TRANSACTION;", [])?;
    let conn_id = conn_pool.insert(ConnState::new(conn));
    Ok(conn_id)
}

fn exec(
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

fn fetch(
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

fn exec_batch(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
    query: String,
    rows: SendRows,
) -> Result<i64, Error> {
    let conn = get_conn_mut(conn_pool, conn_id)?;
    // One transaction for the whole batch, like the old raw path.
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

fn batch_fetch(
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

fn rollback(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
    state: TransactionState,
) -> Result<(), Error> {
    if !state.is_active() {
        return Err(InternalError::InvalidTransaction.into());
    }

    let conn = get_conn(conn_pool, conn_id)?;
    conn.conn.execute("ROLLBACK;", [])?;
    state.rollback();
    conn_pool.remove(conn_id);
    Ok(())
}

fn commit(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
    state: TransactionState,
) -> Result<(), Error> {
    if !state.is_active() {
        return Err(InternalError::InvalidTransaction.into());
    }

    let conn = get_conn(conn_pool, conn_id)?;
    conn.conn.execute("COMMIT;", [])?;
    state.commit();
    conn_pool.remove(conn_id);
    Ok(())
}
