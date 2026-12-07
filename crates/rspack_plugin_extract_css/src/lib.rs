#![feature(unique_rc_arc, arbitrary_self_types)]

pub mod css_dependency;
mod css_module;
mod parser_plugin;
pub use parser_plugin::CssExtractJsonData;
pub mod plugin;
mod runtime;
