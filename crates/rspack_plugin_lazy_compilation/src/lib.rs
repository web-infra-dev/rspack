#![feature(unique_rc_arc, arbitrary_self_types)]

mod backend;
mod dependency;
mod factory;
mod module;
mod plugin;
mod utils;

pub use backend::Backend;
pub use plugin::{LazyCompilationPlugin, LazyCompilationTest, LazyCompilationTestCheck};
