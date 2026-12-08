mod bench;
mod bridge;
mod error;
mod runtime;
mod sqlite;
mod vfs;

use godot::prelude::*;

struct AsletExt;

#[gdextension]
unsafe impl ExtensionLibrary for AsletExt {}
