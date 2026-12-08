use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

#[derive(Debug, Clone)]
pub struct TransactionState(Arc<AtomicU8>);

impl TransactionState {
    const ACTIVE: u8 = 0;
    const COMMITTED: u8 = 1;
    const ROLLED_BACK: u8 = 2;

    pub fn new() -> Self {
        Self(Arc::new(AtomicU8::new(Self::ACTIVE)))
    }

    pub fn is_active(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::ACTIVE
    }

    pub fn commit(&self) {
        self.0.store(Self::COMMITTED, Ordering::Release);
    }

    pub fn rollback(&self) {
        self.0.store(Self::ROLLED_BACK, Ordering::Release);
    }
}
