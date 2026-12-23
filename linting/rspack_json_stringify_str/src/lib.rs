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
use rustc_hir::{
  Expr, ExprKind,
  def_id::{DefId, LocalDefId},
};
use rustc_lint::{LateContext, LateLintPass};
use rustc_middle::ty;

dylint_linting::impl_late_lint! {
  /// Use Rspack's shared helper for JSON string literals.
  pub RSPACK_JSON_STRINGIFY_STR,
  Deny,
  "use rspack_util::json_stringify_str to serialize a single string",
  RspackJsonStringifyStr::default()
}

#[derive(Default)]
struct RspackJsonStringifyStr {
  serializers: Vec<DefId>,
  escapers: Vec<DefId>,
  stringify_str: Option<LocalDefId>,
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

    self.escapers = lookup_path_str(cx.tcx, PathNS::Value, "json_escape_simd::escape");
    self.stringify_str = lookup_path_str(cx.tcx, PathNS::Value, "rspack_util::json_stringify_str")
      .into_iter()
      .find_map(DefId::as_local);
  }

  fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
    let ExprKind::Call(callee, [arg]) = expr.kind else {
      return;
    };
    if expr.span.from_expansion() || (self.serializers.is_empty() && self.escapers.is_empty()) {
      return;
    }

    let typeck = cx.typeck_results();
    let ty::FnDef(def_id, _) = *typeck.expr_ty(callee).kind() else {
      return;
    };
    let message = if self.escapers.contains(&def_id) {
      // Only the shared helper itself calls the underlying escaper.
      if self.stringify_str == Some(cx.tcx.hir_enclosing_body_owner(expr.hir_id)) {
        return;
      }
      "direct call to `json_escape_simd::escape`"
    } else if self.serializers.contains(&def_id) {
      // Other string-like types can have a custom Serialize implementation.
      let ty = typeck.expr_ty_adjusted(arg).peel_refs();
      if !ty.is_str() && !ty.is_lang_item(cx, LangItem::String) {
        return;
      }
      "generic JSON serialization of a single string"
    } else {
      return;
    };

    span_lint_and_help(
      cx,
      RSPACK_JSON_STRINGIFY_STR,
      expr.span,
      message,
      None,
      "use `rspack_util::json_stringify_str` to escape and quote the string directly",
    );
  }
}
