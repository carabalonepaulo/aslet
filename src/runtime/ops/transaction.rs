use std::ffi::CString;
use std::ptr;

use rusqlite::ffi;
use slab::Slab;

use crate::error::{Error, InternalError};
use crate::runtime::session::{ConnState, get_conn};
use crate::runtime::transaction::TransactionState;
use crate::sqlite::error::sqlite_error;

pub fn rollback(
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

pub fn commit(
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

/// Runs a savepoint and rolls it back on drop unless `release` succeeds.
///
/// The raw database pointer is used instead of `&Connection` so the guard does
/// not borrow the connection while `ConnState::prepare` needs `&mut ConnState`.
pub struct SavepointGuard {
    db: *mut ffi::sqlite3,
    name: &'static str,
    active: bool,
}

impl SavepointGuard {
    pub fn begin(db: *mut ffi::sqlite3, name: &'static str) -> Result<Self, Error> {
        exec_sql(db, &format!("SAVEPOINT {name}"))?;
        Ok(Self {
            db,
            name,
            active: true,
        })
    }

    pub fn release(mut self) -> Result<(), Error> {
        let result = exec_sql(self.db, &format!("RELEASE {name}", name = self.name));
        if result.is_ok() {
            self.active = false;
        }
        result
    }
}

impl Drop for SavepointGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = exec_sql(
                self.db,
                &format!("ROLLBACK TO {name}; RELEASE {name}", name = self.name),
            );
        }
    }
}

fn exec_sql(db: *mut ffi::sqlite3, sql: &str) -> Result<(), Error> {
    let sql = CString::new(sql).map_err(|_| InternalError::Unreachable)?;
    let rc = unsafe { ffi::sqlite3_exec(db, sql.as_ptr(), None, ptr::null_mut(), ptr::null_mut()) };
    if rc != ffi::SQLITE_OK {
        return Err(sqlite_error(db, rc).into());
    }
    Ok(())
}
