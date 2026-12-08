use godot::{builtin::PackedStringArray, prelude::*};

/// A flat parameter array moved to the worker.
///
/// Types are validated by the bind path on the worker. Nothing is converted on
/// the main thread.
pub struct SendParams {
    pub values: VarArray,
}

// SAFETY: the array is moved to exactly one worker thread. Godot arrays use
// atomic copy-on-write references and are not accessed concurrently.
unsafe impl Send for SendParams {}

impl SendParams {
    pub fn new(values: VarArray) -> Self {
        Self { values }
    }
}

/// Nested parameter rows moved to the worker.
pub struct SendRows {
    pub rows: VarArray,
}

// SAFETY: same as `SendParams`; each entry is expected to be an `Array`.
unsafe impl Send for SendRows {}

impl SendRows {
    pub fn new(rows: VarArray) -> Self {
        Self { rows }
    }
}

/// Result rows materialized as Godot values on the worker.
pub struct GodotRows {
    pub rows: VarArray,
    pub columns: PackedStringArray,
}

// SAFETY: the value is built on the worker and moved to the main thread exactly
// once. Godot's arrays and strings are copy-on-write with atomic reference
// counts and are not touched by two threads at the same time.
unsafe impl Send for GodotRows {}
