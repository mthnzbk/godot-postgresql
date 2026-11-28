mod client;
mod config;
mod listener;
mod query_task;
mod result;
mod runtime;
mod transaction;
mod types;

use godot::prelude::*;

struct GodotPostgresExtension;

#[gdextension]
unsafe impl ExtensionLibrary for GodotPostgresExtension {}
