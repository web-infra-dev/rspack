#![feature(rustc_private, default_field_values)]

extern crate rustc_errors;
extern crate rustc_hir;

use rustc_errors::DiagDecorator;
use rustc_hir::{Expr, ExprKind};
use rustc_lint::{LateContext, LateLintPass, LintContext};

dylint_linting::declare_late_lint! {
  /// Require simple arguments because `concat_string!` evaluates each argument twice.
  pub RSPACK_CONCAT_STRING_ARGS,
  Warn,
  "complex expressions passed to `concat_string!`"
}

fn is_simple(expr: &Expr<'_>) -> bool {
  match expr.kind {
    ExprKind::Lit(_) | ExprKind::Path(_) => true,
    ExprKind::Field(base, _) | ExprKind::AddrOf(_, _, base) => is_simple(base),
    _ => false,
  }
}

impl<'tcx> LateLintPass<'tcx> for RspackConcatStringArgs {
  fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
    // concat-string 1.0.1 expands each argument to `AsRef::<str>::as_ref(&$s).len()`
    // and then `buf.push_str($s.as_ref())`. Only the first use adds an explicit borrow.
    let ExprKind::AddrOf(_, _, arg) = expr.kind else {
      return;
    };
    let Some(def_id) = expr.span.ctxt().outer_expn_data().macro_def_id else {
      return;
    };
    if cx.tcx.crate_name(def_id.krate).as_str() != "concat_string"
      || cx.tcx.item_name(def_id).as_str() != "concat_string"
      || is_simple(arg)
    {
      return;
    }

    cx.emit_span_lint(
      RSPACK_CONCAT_STRING_ARGS,
      arg.span.source_callsite(),
      DiagDecorator(|diag| {
        diag.primary_message("`concat_string!` evaluates this expression twice");
        diag.help("bind the result to a local variable before passing it to `concat_string!`");
      }),
    );
  }
}
