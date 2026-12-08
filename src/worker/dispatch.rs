use crossbeam::channel::{Receiver, Sender};
use godot::{builtin::Array, global::printerr, meta::ToGodot};
use rusqlite::{Connection, OpenFlags, ToSql};
use slab::Slab;

use crate::{
    api::transaction::TransactionState,
    backup::BackupState,
    db,
    error::{Error, InternalError},
    types::{GodotRows, Row, Rows, godot_columns, godot_row},
    worker::messages::{InputMessage, OutputMessage},
};

pub fn message_loop(input_receiver: Receiver<InputMessage>, output_sender: Sender<OutputMessage>) {
    let mut conn_pool: Slab<Connection> = Slab::new();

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
            InputMessage::BatchExec(conn_id, ctx, query, batch) => {
                let result = match batch {
                    Ok(batch) => exec_batch(&conn_pool, conn_id, &query, &batch),
                    Err(err) => Err(err),
                };
                handle!(ctx, result, OutputMessage::Exec);
            }
            InputMessage::BatchFetch(conn_id, ctx, query, rows) => {
                let result = match rows {
                    Ok(rows) => batch_fetch(&conn_pool, conn_id, rows, query),
                    Err(err) => Err(err),
                };
                handle!(ctx, result, OutputMessage::BatchFetch);
            }
            InputMessage::Exec(conn_id, ctx, query, params) => {
                handle!(
                    ctx,
                    exec(&conn_pool, conn_id, params, query),
                    OutputMessage::Exec
                );
            }
            InputMessage::Fetch(conn_id, ctx, query, params) => {
                handle!(
                    ctx,
                    fetch(&conn_pool, conn_id, params, query),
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

fn get_conn(conn_pool: &Slab<Connection>, conn_id: usize) -> Result<&Connection, Error> {
    conn_pool
        .get(conn_id)
        .ok_or_else(|| InternalError::InvalidConnection(conn_id).into())
}

fn exec_batch(
    conn_pool: &Slab<Connection>,
    conn_id: usize,
    query: &str,
    batch: &crate::raw::RawBatch,
) -> Result<i64, Error> {
    let conn = get_conn(conn_pool, conn_id)?;
    crate::raw::exec_batch(conn, query, batch).map_err(Error::from)
}

fn open(conn_pool: &mut Slab<Connection>, path: String) -> Result<(usize, String), Error> {
    let conn = db::open_conn(&path, OpenFlags::default())?;
    let conn_id = conn_pool.insert(conn);
    Ok((conn_id, path))
}

fn begin_transaction(conn_pool: &mut Slab<Connection>, path: String) -> Result<usize, Error> {
    let conn = db::open_conn(&path, OpenFlags::default())?;
    conn.execute("BEGIN TRANSACTION;", [])?;
    let conn_id = conn_pool.insert(conn);
    Ok(conn_id)
}

fn exec(
    conn_pool: &Slab<Connection>,
    conn_id: usize,
    params: Row,
    query: String,
) -> Result<i64, Error> {
    let conn = get_conn(conn_pool, conn_id)?;
    let mut stmt = conn.prepare_cached(&query)?;
    let params: Vec<&dyn ToSql> = params.as_ref().iter().map(|v| v as &dyn ToSql).collect();
    Ok(stmt.execute(params.as_slice()).map(|v| v as i64)?)
}

fn fetch(
    conn_pool: &Slab<Connection>,
    conn_id: usize,
    params: Row,
    query: String,
) -> Result<GodotRows, Error> {
    let params: Vec<&dyn ToSql> = params.as_ref().iter().map(|v| v as &dyn ToSql).collect();
    let conn = get_conn(conn_pool, conn_id)?;
    let mut stmt = conn.prepare_cached(&query)?;
    let columns = godot_columns(&stmt.column_names());

    let mut rows = Array::new();
    let mut query = stmt.query(params.as_slice())?;
    while let Some(row) = query.next()? {
        rows.push(&godot_row(row).to_variant());
    }

    Ok(GodotRows { rows, columns })
}

fn batch_fetch(
    conn_pool: &Slab<Connection>,
    conn_id: usize,
    rows: Rows,
    query: String,
) -> Result<(GodotRows, Vec<i64>), Error> {
    let conn = get_conn(conn_pool, conn_id)?;
    // One read transaction for the whole batch. Without it every statement
    // takes and releases a file lock, which dominates on Windows.
    conn.execute_batch("SAVEPOINT aslet_batch_fetch;")?;
    match batch_fetch_rows(conn, rows, query) {
        Ok(value) => {
            conn.execute_batch("RELEASE aslet_batch_fetch;")?;
            Ok(value)
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK TO aslet_batch_fetch; RELEASE aslet_batch_fetch;");
            Err(err)
        }
    }
}

fn batch_fetch_rows(
    conn: &Connection,
    rows: Rows,
    query: String,
) -> Result<(GodotRows, Vec<i64>), Error> {
    let mut stmt = conn.prepare_cached(&query)?;
    let columns = godot_columns(&stmt.column_names());

    let mut result = Array::new();
    let mut counts = Vec::with_capacity(rows.as_ref().len());
    for params in rows.as_ref().iter() {
        let params: Vec<&dyn ToSql> = params.as_ref().iter().map(|v| v as &dyn ToSql).collect();
        let mut query = stmt.query(params.as_slice())?;
        let mut count = 0i64;
        while let Some(row) = query.next()? {
            result.push(&godot_row(row).to_variant());
            count += 1;
        }
        counts.push(count);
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
    conn_pool: &mut Slab<Connection>,
    conn_id: usize,
    state: TransactionState,
) -> Result<(), Error> {
    if !state.is_active() {
        return Err(InternalError::InvalidTransaction.into());
    }

    let conn = get_conn(conn_pool, conn_id)?;
    conn.execute("ROLLBACK;", []).map_err(Error::from)?;
    state.rollback();
    conn_pool.remove(conn_id);
    Ok(())
}

fn commit(
    conn_pool: &mut Slab<Connection>,
    conn_id: usize,
    state: TransactionState,
) -> Result<(), Error> {
    if !state.is_active() {
        return Err(InternalError::InvalidTransaction.into());
    }

    let conn = get_conn(conn_pool, conn_id)?;
    conn.execute("COMMIT;", []).map_err(Error::from)?;
    state.commit();
    conn_pool.remove(conn_id);
    Ok(())
}
