use slab::Slab;

use crate::error::{Error, InternalError};
use crate::runtime::session::{ConnState, get_conn};
use crate::runtime::transaction::TransactionState;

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
