use rspack_intern::AtomRef;
use swc_next_ecma_ast::{ChainExpression, Expr, IdentifierReference, MemberExpression};

use super::{AllowedMemberTypes, ExportedVariableInfo, JavascriptParser, MemberExpressionInfo};
use crate::visitors::{BindingState, PatternIdentifier, VariableInfoFlags};

const NAME_FLAGS: VariableInfoFlags = VariableInfoFlags::FREE.union(VariableInfoFlags::TAGGED);

/// callHooksForName/callHooksForInfo in webpack
/// webpack use HookMap and filter at callHooksForName/callHooksForInfo
/// we need to pass the name to hook to filter in the hook
pub trait CallHooksName {
  fn call_hooks_name<'parser, F, T>(
    &self,
    parser: &mut JavascriptParser<'parser>,
    hook_call: F,
  ) -> Option<T>
  where
    F: Fn(&mut JavascriptParser<'parser>, &str) -> Option<T>;
}

impl CallHooksName for IdentifierReference {
  /// Dispatches hooks through the semantic binding, or the free name when no binding is active.
  fn call_hooks_name<'parser, F, T>(
    &self,
    parser: &mut JavascriptParser<'parser>,
    hook_call: F,
  ) -> Option<T>
  where
    F: Fn(&mut JavascriptParser<'parser>, &str) -> Option<T>,
  {
    parser.call_hooks_for_identifier(*self, NAME_FLAGS, hook_call)
  }
}

impl CallHooksName for PatternIdentifier {
  fn call_hooks_name<'parser, F, T>(
    &self,
    parser: &mut JavascriptParser<'parser>,
    hook_call: F,
  ) -> Option<T>
  where
    F: Fn(&mut JavascriptParser<'parser>, &str) -> Option<T>,
  {
    match self {
      Self::Reference(identifier) => identifier.call_hooks_name(parser, hook_call),
      Self::Binding(_) => parser.call_hooks_name(self.name(parser.ast.ast), hook_call),
    }
  }
}

impl<'parser> JavascriptParser<'parser> {
  pub(crate) fn call_hooks_for_identifier<F, T>(
    &mut self,
    identifier: IdentifierReference,
    name_flags: VariableInfoFlags,
    hook_call: F,
  ) -> Option<T>
  where
    F: Fn(&mut Self, &str) -> Option<T>,
  {
    let resolution = self
      .definitions_db
      .semantic_context
      .identifier_resolution(self.ast, identifier);
    if let Some(state) = self
      .definitions_db
      .resolve_identifier(self.ast, identifier, resolution)
    {
      call_hooks_info_with_flags(state, self, name_flags, hook_call)
    } else {
      let ast = self.ast.ast;
      hook_call(self, ast.get_utf8(identifier.name(ast)))
    }
  }

  pub fn call_hooks_name<'key, F, T>(
    &mut self,
    name: impl Into<AtomRef<'key>>,
    hook_call: F,
  ) -> Option<T>
  where
    F: Fn(&mut Self, &str) -> Option<T>,
  {
    let name = name.into();
    if let Some(state) = self.definitions_db.resolve(name) {
      call_hooks_info(state, self, hook_call)
    } else {
      hook_call(self, name.as_str())
    }
  }
}

#[allow(unused_lifetimes)]
impl CallHooksName for ExportedVariableInfo {
  fn call_hooks_name<'parser, F, T>(
    &self,
    parser: &mut JavascriptParser<'parser>,
    hooks_call: F,
  ) -> Option<T>
  where
    F: Fn(&mut JavascriptParser<'parser>, &str) -> Option<T>,
  {
    match self {
      ExportedVariableInfo::Name(n) => parser.call_hooks_name(n, hooks_call),
      ExportedVariableInfo::VariableInfo(v) => call_hooks_info(*v, parser, hooks_call),
    }
  }
}
#[allow(unused_lifetimes)]
impl CallHooksName for MemberExpression {
  fn call_hooks_name<'parser, F, T>(
    &self,
    parser: &mut JavascriptParser<'parser>,
    hook_call: F,
  ) -> Option<T>
  where
    F: Fn(&mut JavascriptParser<'parser>, &str) -> Option<T>,
  {
    let Some(MemberExpressionInfo::Expression(expr_name)) = parser.get_member_expression_info(
      Expr::MemberExpression(*self),
      AllowedMemberTypes::Expression,
    ) else {
      return None;
    };

    let members = expr_name.members;
    if members.is_empty() {
      expr_name.root_info.call_hooks_name(parser, hook_call)
    } else {
      hook_call(parser, &expr_name.name)
    }
  }
}
#[allow(unused_lifetimes)]
impl CallHooksName for ChainExpression {
  fn call_hooks_name<'parser, F, T>(
    &self,
    parser: &mut JavascriptParser<'parser>,
    hook_call: F,
  ) -> Option<T>
  where
    F: Fn(&mut JavascriptParser<'parser>, &str) -> Option<T>,
  {
    let Some(MemberExpressionInfo::Expression(expr_name)) = parser
      .get_member_expression_info_from_expr(
        Expr::ChainExpression(*self),
        AllowedMemberTypes::Expression,
      )
    else {
      return None;
    };

    let members = expr_name.members;
    if members.is_empty() {
      expr_name.root_info.call_hooks_name(parser, hook_call)
    } else {
      hook_call(parser, &expr_name.name)
    }
  }
}

pub(super) fn call_hooks_info<'parser, F, T>(
  id: BindingState,
  parser: &mut JavascriptParser<'parser>,
  hook_call: F,
) -> Option<T>
where
  F: Fn(&mut JavascriptParser<'parser>, &str) -> Option<T>,
{
  call_hooks_info_with_flags(id, parser, NAME_FLAGS, hook_call)
}

fn call_hooks_info_with_flags<'parser, F, T>(
  id: BindingState,
  parser: &mut JavascriptParser<'parser>,
  name_flags: VariableInfoFlags,
  hook_call: F,
) -> Option<T>
where
  F: Fn(&mut JavascriptParser<'parser>, &str) -> Option<T>,
{
  if matches!(id, BindingState::Normal(_)) {
    return None;
  }
  let info = parser.definitions_db.expect_get_variable(id);
  let mut next_tag_info = info.tag_info;

  while let Some(tag_info_id) = next_tag_info {
    parser.current_tag_info = Some(tag_info_id);
    let tag_info = parser.definitions_db.expect_get_tag_info(tag_info_id);
    let next = tag_info.next;
    let result = hook_call(parser, tag_info.tag);
    parser.current_tag_info = None;
    if result.is_some() {
      return result;
    }
    next_tag_info = next;
  }

  let info = parser.definitions_db.expect_get_variable(id);
  if let Some(name) = info.name
    && info.flags.intersects(name_flags)
  {
    let result = hook_call(parser, &name.clone());
    if result.is_some() {
      return result;
    }
  }

  None
}
