use godot::prelude::*;

use crate::{
    bridge::{aslet::Aslet, send, task::AsletTask, tasks::Tasks},
    runtime::{
        Worker,
        ops::backup::BackupRequest,
        protocol::{InputMessage, SendRows},
    },
};

/// Represents a connection to a SQLite database.
#[derive(GodotClass)]
#[class(no_init, base=RefCounted)]
pub struct AsletConn {
    aslet: Gd<Aslet>,
    conn_id: usize,
    path: String,
    worker: Worker,
    tasks: Tasks,
}

#[godot_api]
impl AsletConn {
    pub fn new(
        aslet: Gd<Aslet>,
        conn_id: usize,
        path: String,
        worker: Worker,
        tasks: Tasks,
    ) -> Gd<Self> {
        Gd::from_object(Self {
            aslet,
            conn_id,
            path,
            worker,
            tasks,
        })
    }

    /// Starts a new database transaction.
    ///
    /// This function requests the worker to begin a new transaction, returning an [AsletTask]
    /// that yields the resulting [AsletTransaction] object once it’s ready.
    ///
    /// The transaction uses its own dedicated connection, ensuring isolation from concurrent
    /// asynchronous operations on other connections.
    ///
    /// # Returns
    ///
    /// Returns an [AsletTask] that yields **once**, producing an [Array] with one of the following forms:
    ///
    /// * `[OK, transaction]` — transaction successfully started.
    /// * `[FAILED, code, errmsg]` — failed to start transaction. `code` is an `int` representing the error type, and `errmsg` is a `String` containing a human-readable error message.
    ///
    /// # Example
    /// ```gdscript
    /// var result := await db.transaction().done as Array
    /// if result[0] == OK:
    ///     var tx := result[1] as AsletTransaction
    ///     await tx.exec("insert into test values (?1)", [42]).done
    ///     await tx.commit().done
    /// else:
    ///     push_error(result[2])
    /// ```
    #[func]
    fn transaction(&self) -> Gd<AsletTask> {
        let (task_ctx, task) = self.tasks.create(self.aslet.clone());
        self.worker.send(InputMessage::BeginTransaction(
            task_ctx,
            self.path.to_string(),
        ));
        task
    }

    /// Executes a prepared statement once per row, inside a single transaction.
    ///
    /// This is the batch form of [method AsletConn.exec]. It works for any DML
    /// statement: `INSERT`, `UPDATE`, `DELETE`, etc. Each entry in `rows` is a
    /// parameter set for one execution.
    ///
    /// # Parameters
    ///
    /// * `sql` — The SQL statement, with placeholders (`?1`, `?2`, etc.) for parameters.
    /// * `rows` — An array of arrays; each inner array is one parameter set.
    ///
    /// # Returns
    ///
    /// Returns an [AsletTask] that yields **once**, producing an [Array] with one of the following forms:
    ///
    /// * `[OK, n]` — `n` is the total number of affected rows.
    /// * `[FAILED, code, errmsg]` — the batch failed. `code` is an `int` representing the error type, and `errmsg` is a `String` containing a human-readable error message.
    ///
    /// # Example
    /// ```gdscript
    /// var rows := [[1, "a"], [2, "b"]]
    /// var result := await db.batch_exec("insert into test (id, name) values (?1, ?2)", rows).done as Array
    /// if result[0] == FAILED:
    ///     push_error(result[2])
    /// ```
    #[func]
    fn batch_exec(&self, sql: GString, rows: Array<Variant>) -> Gd<AsletTask> {
        let batch = SendRows::new(rows);
        let (task_ctx, task) = self.tasks.create(self.aslet.clone());
        self.worker.send(InputMessage::BatchExec(
            self.conn_id,
            task_ctx,
            sql.into(),
            batch,
        ));
        task
    }

    /// Alias for [method AsletConn.batch_exec].
    ///
    /// `batch_insert` is not limited to inserts; it accepts any DML statement.
    #[func]
    fn batch_insert(&self, sql: GString, rows: Array<Variant>) -> Gd<AsletTask> {
        self.batch_exec(sql, rows)
    }

    /// Executes a SQL statement that does not return rows.
    ///
    /// This function is used for statements like `INSERT`, `UPDATE`, or `DELETE`.
    /// It sends the SQL command and parameters to the worker thread and returns an [AsletTask].
    ///
    /// # Parameters
    ///
    /// * `sql` — The SQL statement to execute.
    /// * `params` — Statement parameters to bind, as an array of [Variant] values.
    ///
    /// # Returns
    ///
    /// Returns an [AsletTask] that yields **once**, producing an [Array] with one of the following forms:
    ///
    /// * `[OK, n]` — statement executed successfully, where `n` is the number of affected rows.
    /// * `[FAILED, code, errmsg]` — execution failed. `code` is an `int` representing the error type, and `errmsg` is a `String` containing a human-readable error message.
    ///
    /// # Example
    /// ```gdscript
    /// var result := await db.exec("delete from test", []).done as Array
    /// if result[0] == OK:
    ///     print("Deleted rows:", result[1])
    /// else:
    ///     push_error(result[2])
    /// ```
    #[func]
    fn exec(&self, sql: GString, params: Array<Variant>) -> Gd<AsletTask> {
        send::exec(
            &self.aslet,
            self.conn_id,
            &self.worker,
            &self.tasks,
            sql,
            params,
        )
    }

    /// Executes a SQL query and retrieves rows.
    ///
    /// This function sends the query and its parameters to the worker thread for execution.
    /// It returns an [AsletTask] representing the asynchronous operation.
    ///
    /// # Parameters
    ///
    /// * `sql` — The SQL query to execute.
    /// * `params` — Query parameters to bind, as an array of [Variant] values.
    ///
    /// # Returns
    ///
    /// Returns an [AsletTask] that yields **once**, producing an [Array] with one of the following forms:
    ///
    /// * `[OK, rows, columns]` — query executed successfully. `rows` is an [Array] of [Array]s (one per row) and `columns` is a [PackedStringArray].
    /// * `[FAILED, code, errmsg]` — query failed. `code` is an `int` representing the error type, and `errmsg` is a `String` containing a human-readable error message.
    ///
    /// # Example
    /// ```gdscript
    /// var result := await db.fetch("select * from test", []).done as Array
    /// if result[0] == OK:
    ///     for row in result[1]: print(row) # [id, name, value]
    /// else:
    ///     push_error(result[2])
    /// ```
    #[func]
    fn fetch(&self, sql: GString, params: Array<Variant>) -> Gd<AsletTask> {
        send::fetch(
            &self.aslet,
            self.conn_id,
            &self.worker,
            &self.tasks,
            sql,
            params,
        )
    }

    /// Executes a SQL query and returns the values in one flat array.
    ///
    /// The result is `[OK, values, columns, width]`: `values` is row-major, so
    /// the value at row `r` and column `c` is `values[r * width + c]`.
    /// `columns` is a [PackedStringArray] and `width` is the column count.
    #[func]
    fn fetch_flat(&self, sql: GString, params: Array<Variant>) -> Gd<AsletTask> {
        send::fetch_flat(
            &self.aslet,
            self.conn_id,
            &self.worker,
            &self.tasks,
            sql,
            params,
        )
    }

    /// Runs a statement once per parameter row and returns all result rows.
    ///
    /// This is the batch form of [method AsletConn.fetch]: one prepared statement
    /// and one worker round trip. `rows` is a flat array of results in input
    /// order, and `counts[i]` is how many result rows the `i`-th parameter row
    /// produced (`counts` is a `PackedInt64Array`).
    ///
    /// # Parameters
    ///
    /// * `sql` — The SQL statement to execute.
    /// * `rows` — An array of arrays, where each inner array is one parameter set.
    ///
    /// # Returns
    ///
    /// Returns an [AsletTask] that yields **once**, producing an [Array] with one of the following forms:
    ///
    /// * `[OK, rows, columns, counts]` — results for every parameter row. `rows` is a flat [Array] of [Array]s, `columns` is a [PackedStringArray], and `counts` is a [PackedInt64Array] with one entry per input row.
    /// * `[FAILED, code, errmsg]` — the batch failed. `code` is an `int` representing the error type, and `errmsg` is a `String` containing a human-readable error message.
    ///
    /// # Example
    /// ```gdscript
    /// var ids := [[1], [2], [3]]
    /// var result := await db.batch_fetch("select * from test where id = ?1", ids).done as Array
    /// if result[0] == OK:
    ///     for row in result[1]:
    ///         print(row)
    /// ```
    #[func]
    fn batch_fetch(&self, sql: GString, rows: Array<Variant>) -> Gd<AsletTask> {
        let rows = SendRows::new(rows);
        let (task_ctx, task) = self.tasks.create(self.aslet.clone());
        self.worker.send(InputMessage::BatchFetch(
            self.conn_id,
            task_ctx,
            sql.into(),
            rows,
        ));
        task
    }

    /// Flat version of [method AsletConn.batch_fetch].
    ///
    /// The result is `[OK, values, columns, width, counts]`: `values` is
    /// row-major (`values[row * width + col]`), `width` is the column count,
    /// and `counts[i]` is how many result rows the `i`-th parameter row
    /// produced.
    #[func]
    fn batch_fetch_flat(&self, sql: GString, rows: Array<Variant>) -> Gd<AsletTask> {
        let rows = SendRows::new(rows);
        let (task_ctx, task) = self.tasks.create(self.aslet.clone());
        self.worker.send(InputMessage::BatchFetchFlat(
            self.conn_id,
            task_ctx,
            sql.into(),
            rows,
        ));
        task
    }

    /// Starts an incremental database backup.
    ///
    /// This function creates a `BackupRequest` with the destination path, number of pages per step,
    /// and a [Callable] for progress reporting, then sends it to the worker thread responsible for the backup.
    ///
    /// # Parameters
    ///
    /// * `dst` — Path to the destination database.
    /// * `step` — Number of pages to process per backup step.
    /// * `progress` — A [Callable] that will be called periodically to report progress.
    ///   The callable **must** have the following signature:
    ///   ```gdscript
    ///   func(page_count: int, remaining: int)
    ///   ```
    ///   - `page_count` — total pages in the backup.
    ///   - `remaining` — pages still to be copied.
    ///
    /// # Returns
    ///
    /// Returns an [AsletTask] representing the backup task.  
    /// The task yields **once**, returning an [Array] with one of the following forms:
    ///
    /// * `[OK]` — backup done successfully.
    /// * `[FAILED, code, errmsg]` — backup failed. `code` is an `int` representing the error type, and `errmsg` is a `String` containing a human-readable error message.
    #[func]
    fn backup(&self, dst: GString, step: i32, progress: Callable) -> Option<Gd<AsletTask>> {
        let (task_ctx, task) = self.tasks.create(self.aslet.clone());
        self.worker.send(InputMessage::BeginBackup(
            task_ctx,
            BackupRequest {
                src: self.path.clone(),
                dst: dst.to_string(),
                step,
                progress,
            },
        ));
        Some(task)
    }
}

impl Drop for AsletConn {
    fn drop(&mut self) {
        self.worker.send(InputMessage::CloseConn(self.conn_id));
    }
}
