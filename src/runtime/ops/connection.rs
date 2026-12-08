use rusqlite::OpenFlags;
use slab::Slab;

use crate::error::Error;
use crate::runtime::session::ConnState;
use crate::sqlite::open::open_conn;

pub fn open(conn_pool: &mut Slab<ConnState>, path: String) -> Result<(usize, String), Error> {
    let conn = open_conn(&path, OpenFlags::default())?;
    let conn_id = conn_pool.insert(ConnState::new(conn));
    Ok((conn_id, path))
}

pub fn begin_transaction(conn_pool: &mut Slab<ConnState>, path: String) -> Result<usize, Error> {
    let conn = open_conn(&path, OpenFlags::default())?;
    conn.execute("BEGIN TRANSACTION;", [])?;
    let conn_id = conn_pool.insert(ConnState::new(conn));
    Ok(conn_id)
}
