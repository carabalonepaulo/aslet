use godot::prelude::*;

use crate::{
    bridge::{aslet::Aslet, send, task::AsletTask, tasks::Tasks},
    runtime::{TransactionState, Worker, protocol::InputMessage},
};

/// Represents a database transaction.
///
/// An `AsletTransaction` groups multiple operations (queries, inserts, updates)
/// into a single unit of work. Changes can be committed or rolled back.
///
/// Each `AsletTransaction` holds its own dedicated database connection rather than
/// sharing one. This isolation ensures that the transaction’s state remains
/// unaffected by asynchronous operations or concurrent interactions occurring
/// on other connections.
#[derive(GodotClass)]
#[class(no_init, base=RefCounted)]
pub struct AsletTransaction {
    aslet: Gd<Aslet>,
    conn_id: usize,
    worker: Worker,
    state: TransactionState,
    tasks: Tasks,
}

#[godot_api]
impl AsletTransaction {
    /// Creates a new [AsletTransaction].
    pub fn new(aslet: Gd<Aslet>, conn_id: usize, worker: Worker, tasks: Tasks) -> Gd<Self> {
        Gd::from_object(Self {
            aslet,
            conn_id,
            worker,
            tasks,
            state: TransactionState::new(),
        })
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
    /// var result := await tx.exec("delete from test", []).done as Array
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
    /// var result := await tx.fetch("select * from test", []).done as Array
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

    /// Flat version of [method AsletTransaction.fetch].
    ///
    /// The result is `[OK, values, columns, width]`: `values` is row-major
    /// (`values[row * width + col]`), `columns` is a [PackedStringArray] and
    /// `width` is the column count.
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

    /// Commits all changes made during the transaction.
    ///
    /// This function finalizes the transaction, permanently applying all changes
    /// made since it began. Once committed, the transaction becomes invalid for further use.
    ///
    /// # Returns
    ///
    /// Returns an [AsletTask] that yields **once**, producing an [Array] with one of the following forms:
    ///
    /// * `[OK]` — commit done successfully.
    /// * `[FAILED, code, errmsg]` — commit failed. `code` is an `int` representing the error type, and `errmsg` is a `String` containing a human-readable error message.
    ///
    /// # Example
    /// ```gdscript
    /// var result := await tx.commit().done as Array
    /// if result[0] == OK:
    ///     print("Transaction committed")
    /// else:
    ///     push_error(result[2])
    /// ```
    #[func]
    fn commit(&self) -> Gd<AsletTask> {
        let (task_ctx, task) = self.tasks.create(self.aslet.clone());
        self.worker.send(InputMessage::Commit(
            task_ctx,
            self.conn_id,
            self.state.clone(),
        ));
        task
    }

    /// Rolls back all changes made during the transaction.
    ///
    /// This function reverts all operations performed within the transaction,
    /// restoring the database to its previous state.
    ///
    /// # Returns
    ///
    /// Returns an [AsletTask] that yields **once**, producing an [Array] with one of the following forms:
    ///
    /// * `[OK]` — transaction rolled back successfully.
    /// * `[FAILED, code, errmsg]` — rollback failed. `code` is an `int` representing the error type, and `errmsg` is a `String` containing a human-readable error message.
    ///
    /// # Example
    /// ```gdscript
    /// var result := await tx.rollback().done as Array
    /// if result[0] == FAILED:
    ///     push_error(result[2])
    /// ```
    #[func]
    fn rollback(&self) -> Gd<AsletTask> {
        let (task_ctx, task) = self.tasks.create(self.aslet.clone());
        self.worker.send(InputMessage::Rollback(
            task_ctx,
            self.conn_id,
            self.state.clone(),
        ));
        task
    }
}

impl Drop for AsletTransaction {
    fn drop(&mut self) {
        self.rollback();
    }
}
