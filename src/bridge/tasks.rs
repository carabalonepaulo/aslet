use std::{cell::RefCell, rc::Rc};

use godot::prelude::*;
use slab::Slab;

use crate::bridge::{aslet::Aslet, task::AsletTask};
use crate::runtime::TaskContext;

#[derive(Debug, Clone)]
pub struct Tasks(Rc<RefCell<Slab<Gd<AsletTask>>>>);

impl Tasks {
    pub fn new() -> Self {
        Self(Rc::new(RefCell::new(Slab::new())))
    }

    pub fn create(&self, aslet: Gd<Aslet>) -> (TaskContext, Gd<AsletTask>) {
        let tasks = &mut *self.0.borrow_mut();
        let entry = tasks.vacant_entry();
        let id = entry.key();
        let task_ctx = TaskContext::new(id);
        let task = AsletTask::new(aslet, task_ctx.clone());

        entry.insert(task.clone());
        (task_ctx, task)
    }

    pub fn take(&self, key: usize) -> Option<Gd<AsletTask>> {
        let tasks = &mut *self.0.borrow_mut();
        tasks.try_remove(key)
    }

    pub fn is_empty(&self) -> bool {
        self.0.borrow().is_empty()
    }
}
