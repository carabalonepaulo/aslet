use godot::prelude::*;

use crate::{
    bridge::{aslet::Aslet, task::AsletTask, tasks::Tasks},
    runtime::{
        Worker,
        protocol::{InputMessage, SendParams},
    },
};

pub fn exec(
    aslet: &Gd<Aslet>,
    conn_id: usize,
    worker: &Worker,
    tasks: &Tasks,
    sql: GString,
    params: Array<Variant>,
) -> Gd<AsletTask> {
    let params = SendParams::new(params);
    let (task_ctx, task) = tasks.create(aslet.clone());
    worker.send(InputMessage::Exec(conn_id, task_ctx, sql.into(), params));
    task
}

pub fn fetch(
    aslet: &Gd<Aslet>,
    conn_id: usize,
    worker: &Worker,
    tasks: &Tasks,
    sql: GString,
    params: Array<Variant>,
) -> Gd<AsletTask> {
    let params = SendParams::new(params);
    let (task_ctx, task) = tasks.create(aslet.clone());
    worker.send(InputMessage::Fetch(conn_id, task_ctx, sql.into(), params));
    task
}

pub fn fetch_flat(
    aslet: &Gd<Aslet>,
    conn_id: usize,
    worker: &Worker,
    tasks: &Tasks,
    sql: GString,
    params: Array<Variant>,
) -> Gd<AsletTask> {
    let params = SendParams::new(params);
    let (task_ctx, task) = tasks.create(aslet.clone());
    worker.send(InputMessage::FetchFlat(
        conn_id,
        task_ctx,
        sql.into(),
        params,
    ));
    task
}
