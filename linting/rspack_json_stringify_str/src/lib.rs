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
  /// Use Rspack's shared helpers for JSON string literals.
  pub RSPACK_JSON_STRINGIFY_STR,
  Deny,
  "use rspack_util::json_stringify_str or json_stringify_str_into to serialize a single string",
  RspackJsonStringifyStr::default()
}

#[derive(Default)]
struct RspackJsonStringifyStr {
  serializers: Vec<DefId>,
  escape: Escaper,
  escape_into: Escaper,
}

#[derive(Default)]
struct Escaper {
  functions: Vec<DefId>,
  wrapper: Option<LocalDefId>,
}

impl Escaper {
  fn resolve(cx: &LateContext<'_>, path: &str, wrapper: &str) -> Self {
    Self {
      functions: lookup_path_str(cx.tcx, PathNS::Value, path),
      wrapper: lookup_path_str(cx.tcx, PathNS::Value, wrapper)
        .into_iter()
        .find_map(DefId::as_local),
    }
  }

  fn is_direct_call(&self, cx: &LateContext<'_>, expr: &Expr<'_>, def_id: DefId) -> bool {
    self.functions.contains(&def_id)
      && self.wrapper != Some(cx.tcx.hir_enclosing_body_owner(expr.hir_id))
  }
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

    self.escape = Escaper::resolve(
      cx,
      "json_escape_simd::escape",
      "rspack_util::json_stringify_str",
    );
    self.escape_into = Escaper::resolve(
      cx,
      "json_escape_simd::escape_into",
      "rspack_util::json_stringify_str_into",
    );
  }

  fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
    let ExprKind::Call(callee, args) = expr.kind else {
      return;
    };
    if expr.span.from_expansion() {
      return;
    }
    match args {
      [_] if !self.serializers.is_empty() || !self.escape.functions.is_empty() => {}
      [_, _] if !self.escape_into.functions.is_empty() => {}
      _ => return,
    }

    let typeck = cx.typeck_results();
    let ty::FnDef(def_id, _) = *typeck.expr_ty(callee).kind() else {
      return;
    };
    let (message, help) = if self.escape_into.is_direct_call(cx, expr, def_id) {
      (
        "direct call to `json_escape_simd::escape_into`",
        "use `rspack_util::json_stringify_str_into` to append the quoted string to the buffer",
      )
    } else if self.escape.is_direct_call(cx, expr, def_id) {
      ("direct call to `json_escape_simd::escape`", STRINGIFY_HELP)
    } else if let [arg] = args
      && self.serializers.contains(&def_id)
    {
      // Other string-like types can have a custom Serialize implementation.
      let ty = typeck.expr_ty_adjusted(arg).peel_refs();
      if !ty.is_str() && !ty.is_lang_item(cx, LangItem::String) {
        return;
      }
      (
        "generic JSON serialization of a single string",
        STRINGIFY_HELP,
      )
    } else {
      return;
    };

    span_lint_and_help(
      cx,
      RSPACK_JSON_STRINGIFY_STR,
      expr.span,
      message,
      None,
      help,
    );
  }
}

const STRINGIFY_HELP: &str =
  "use `rspack_util::json_stringify_str` to escape and quote the string directly";
