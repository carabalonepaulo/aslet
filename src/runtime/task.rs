use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering::SeqCst},
};

#[derive(Debug, Clone)]
pub struct TaskContext(usize, Arc<AtomicU8>);

impl TaskContext {
    const WAITING: u8 = 0;
    const CANCELED: u8 = 1;
    const DONE: u8 = 2;

    pub fn new(id: usize) -> Self {
        Self(id, Arc::new(AtomicU8::new(Self::WAITING)))
    }

    pub fn cancel(&self) -> bool {
        self.1
            .compare_exchange(Self::WAITING, Self::CANCELED, SeqCst, SeqCst)
            .is_ok()
    }

    pub fn id(&self) -> usize {
        self.0
    }

    pub fn is_canceled(&self) -> bool {
        self.1.load(SeqCst) == Self::CANCELED
    }

    pub fn done(&self) {
        self.1.store(Self::DONE, SeqCst);
    }
}
