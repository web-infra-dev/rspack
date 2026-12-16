#![recursion_limit = "256"]

extern crate self as rspack_plugin_javascript;

#[cfg(feature = "ast-bench")]
pub mod ast_codegen;
pub mod dependency;
mod magic_comment;
pub mod parser_and_generator;
mod parser_plugin;
mod plugin;
pub mod runtime;
mod runtime_context;
pub mod utils;
pub mod visitors;
pub use magic_comment::{
  RawMagicComment, RspackCommentMap, try_extract_magic_comment,
  try_extract_magic_comment_from_comments,
};
pub use parser_plugin::*;
use rspack_core::rspack_sources::SourceMap;
pub use rspack_intern::Atom;
pub use rspack_macros::implemented_javascript_parser_hooks;

pub use crate::plugin::{
  imported_by_defer_modules_plugin::ImportedByDeferModulesPlugin,
  infer_async_modules_plugin::InferAsyncModulesPlugin, *,
};

#[derive(Debug)]
pub struct TransformOutput {
  pub code: String,
  pub map: Option<SourceMap>,
}

#[derive(Debug)]
pub enum SourceMapsConfig {
  Bool(bool),
  Str(String),
}

impl SourceMapsConfig {}

#[derive(Debug)]
pub enum IsModule {
  Bool(bool),
  Unknown,
}
