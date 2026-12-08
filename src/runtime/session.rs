use std::collections::HashMap;

use rusqlite::Connection;
use slab::Slab;

use crate::error::{Error, InternalError};
use crate::sqlite::statement::RawStmt;

pub struct ConnState {
    // Declared before `conn` so statements are finalized before the database
    // connection is closed.
    pub stmts: HashMap<String, RawStmt>,
    pub conn: Connection,
}

impl ConnState {
    pub fn new(conn: Connection) -> Self {
        Self {
            stmts: HashMap::new(),
            conn,
        }
    }

    pub fn prepare(&mut self, sql: &str) -> Result<&mut RawStmt, Error> {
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

pub fn get_conn(conn_pool: &Slab<ConnState>, conn_id: usize) -> Result<&ConnState, Error> {
    conn_pool
        .get(conn_id)
        .ok_or_else(|| InternalError::InvalidConnection(conn_id).into())
}

pub fn get_conn_mut(
    conn_pool: &mut Slab<ConnState>,
    conn_id: usize,
) -> Result<&mut ConnState, Error> {
    conn_pool
        .get_mut(conn_id)
        .ok_or_else(|| InternalError::InvalidConnection(conn_id).into())
}
