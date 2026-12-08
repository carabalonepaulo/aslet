mod api;
mod backup;
mod db;
mod error;
mod raw;
mod result;
mod tasks;
mod types;
mod vfs;
mod worker;

use godot::prelude::*;

struct AsletExt;

#[gdextension]
unsafe impl ExtensionLibrary for AsletExt {}
