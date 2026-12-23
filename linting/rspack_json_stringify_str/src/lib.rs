#![feature(rustc_private, default_field_values)]

extern crate rustc_attr_ir;
extern crate rustc_hir;
extern crate rustc_middle;

use clippy_utils::{
  diagnostics::span_lint_and_help,
  paths::{PathNS, lookup_path_str},
  res::MaybeDef,
};
use rustc_attr_ir::lang_items::LangItem;
use rustc_hir::{Expr, ExprKind, def_id::DefId};
use rustc_lint::{LateContext, LateLintPass};
use rustc_middle::ty;

dylint_linting::impl_late_lint! {
  /// Prefer Rspack's dedicated JSON string escaper over generic serialization.
  pub RSPACK_JSON_STRINGIFY_STR,
  Deny,
  "use rspack_util::json_stringify_str to serialize a single string",
  RspackJsonStringifyStr::default()
}

#[derive(Default)]
struct RspackJsonStringifyStr {
  serializers: Vec<DefId>,
}

impl<'tcx> LateLintPass<'tcx> for RspackJsonStringifyStr {
  fn check_crate(&mut self, cx: &LateContext<'tcx>) {
    // Resolve public re-exports once so renamed imports have the same identity.
    for path in [
      "simd_json::to_string",
      "simd_json::to_string_pretty",
      "serde_json::to_string",
      "serde_json::to_string_pretty",
      "rspack_util::json_stringify",
      "rspack_util::json_stringify_pretty",
    ] {
      self
        .serializers
        .extend(lookup_path_str(cx.tcx, PathNS::Value, path));
    }
  }

  fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
    let ExprKind::Call(callee, [arg]) = expr.kind else {
      return;
    };
    if expr.span.from_expansion() || self.serializers.is_empty() {
      return;
    }

    let typeck = cx.typeck_results();
    let ty::FnDef(def_id, _) = *typeck.expr_ty(callee).kind() else {
      return;
    };
    if !self.serializers.contains(&def_id) {
      return;
    }

    // Other string-like types can have a custom Serialize implementation.
    let ty = typeck.expr_ty_adjusted(arg).peel_refs();
    if ty.is_str() || ty.is_lang_item(cx, LangItem::String) {
      span_lint_and_help(
        cx,
        RSPACK_JSON_STRINGIFY_STR,
        expr.span,
        "generic JSON serialization of a single string",
        None,
        "use `rspack_util::json_stringify_str` to escape and quote the string directly",
      );
    }
  }
}
