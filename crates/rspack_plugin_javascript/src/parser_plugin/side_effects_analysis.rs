/**
 * Some code is modified based on
 * https://github.com/CPunisher/swc-experimental/blob/57cf78c4bc1b963d4e4946492b88164958e6f764/crates/swc_ecma_utils/src/lib.rs
 * Apache-2.0 licensed
 */
// Conservative, syntax-level side-effects analysis.
//
// Rspack-specific policies such as `/*#__PURE__*/`, `pureFunctions`, parser hooks, and deferred
// import checks stay in `side_effects_parser_plugin`.
use rspack_util::swc::{AstSubRangeExt, PropertyKeyValue, classify_property_key};
use swc_next_ecma_ast::{
  Argument, ArgumentData, ArrayExpression, Ast, BinaryExpression, BinaryOperator, Class,
  ClassElementData, DeclData, Expr, ExprData, Function, IdentifierReference, MethodDefinitionKind,
  NewExpression, ObjectPropertyKindData, PropertyKey, PropertyKind, Stmt, StmtData, SubRange,
  UnaryOperator, VariableKind,
};
use swc_next_ecma_semantic::Semantic;

use crate::visitors::formal_parameters_are_simple_identifiers;

#[derive(Clone, Copy)]
pub(super) struct SideEffectsContext<'a, 'ast> {
  ast: &'a Ast<'ast>,
  semantic: &'a Semantic<'ast>,
  is_unresolved_ref_safe: bool,
  /// Whether `semantic` covers the enclosing module scope (false for separately parsed
  /// synthetic replacement ASTs, where unresolved names may still be shadowed at the call site).
  has_module_semantic: bool,
  in_strict: bool,
  remaining_depth: u8,
}

impl<'a, 'ast> SideEffectsContext<'a, 'ast> {
  pub(super) fn new(
    ast: &'a Ast<'ast>,
    semantic: &'a Semantic<'ast>,
    is_unresolved_ref_safe: bool,
    has_module_semantic: bool,
  ) -> Self {
    Self {
      ast,
      semantic,
      is_unresolved_ref_safe,
      has_module_semantic,
      in_strict: false,
      remaining_depth: 4,
    }
  }

  fn consume_depth(self) -> Option<Self> {
    if self.remaining_depth == 0 {
      return None;
    }

    Some(Self {
      remaining_depth: self.remaining_depth - 1,
      ..self
    })
  }
}

pub(super) fn may_have_side_effects(expression: Expr, ctx: SideEffectsContext<'_, '_>) -> bool {
  let Some(ctx) = ctx.consume_depth() else {
    return true;
  };

  if is_pure_callee(expression, ctx) {
    return false;
  }

  let ast = ctx.ast;
  match ast.expr_data(expression) {
    ExprData::IdentifierReference(identifier) => {
      if ctx.is_unresolved_ref_safe {
        return false;
      }

      if is_unresolved_reference(ctx.semantic, identifier) {
        !matches!(
          ast.get_utf8(identifier.name(ast)),
          "Infinity"
            | "NaN"
            | "Math"
            | "Date"
            | "undefined"
            | "Object"
            | "Array"
            | "Promise"
            | "Boolean"
            | "Number"
            | "String"
            | "BigInt"
            | "Error"
            | "RegExp"
            | "Function"
            | "document"
        )
      } else {
        false
      }
    }
    ExprData::StringLiteral(_)
    | ExprData::NumericLiteral(_)
    | ExprData::BigIntLiteral(_)
    | ExprData::BooleanLiteral(_)
    | ExprData::NullLiteral(_)
    | ExprData::RegExpLiteral(_)
    | ExprData::ThisExpression(_)
    | ExprData::PrivateIdentifier(_) => false,
    ExprData::ParenthesizedExpression(parenthesized) => {
      may_have_side_effects(parenthesized.expression(ast), ctx)
    }
    ExprData::TsAsExpression(expression) => may_have_side_effects(expression.expression(ast), ctx),
    ExprData::TsSatisfiesExpression(expression) => {
      may_have_side_effects(expression.expression(ast), ctx)
    }
    ExprData::TsTypeAssertion(expression) => may_have_side_effects(expression.expression(ast), ctx),
    ExprData::TsNonNullExpression(expression) => {
      may_have_side_effects(expression.expression(ast), ctx)
    }
    ExprData::TsInstantiationExpression(expression) => {
      may_have_side_effects(expression.expression(ast), ctx)
    }
    ExprData::Function(_) | ExprData::ArrowFunctionExpression(_) => false,
    ExprData::Class(class) => class_has_side_effects(ctx, class),
    ExprData::ArrayExpression(array) => {
      ast
        .optional_nodes(array.elements(ast))
        .flatten()
        .any(|argument| match ast.argument_data(argument) {
          ArgumentData::Expr(expression) => may_have_side_effects(expression, ctx),
          ArgumentData::SpreadElement(_) => true,
        })
    }
    ExprData::UnaryExpression(unary) => {
      unary.operator(ast) == UnaryOperator::Delete
        || may_have_side_effects(unary.argument(ast), ctx)
    }
    ExprData::BinaryExpression(binary) => {
      binary_operator_may_have_side_effects(ast, binary)
        || may_have_side_effects(binary.left(ast), ctx)
        || may_have_side_effects(binary.right(ast), ctx)
    }
    ExprData::LogicalExpression(logical) => {
      may_have_side_effects(logical.left(ast), ctx)
        || may_have_side_effects(logical.right(ast), ctx)
    }
    ExprData::MemberExpression(member)
      if !member.computed(ast)
        && member.property(ast).as_identifier_name(ast).is_some()
        && is_global_ref_to(member.object(ast), ctx, "Math") =>
    {
      false
    }
    ExprData::MemberExpression(member)
      if matches!(
        ast.expr_data(member.object(ast)),
        ExprData::ObjectExpression(_)
          | ExprData::Function(_)
          | ExprData::ArrowFunctionExpression(_)
          | ExprData::Class(_)
      ) =>
    {
      let object = member.object(ast);
      if may_have_side_effects(object, ctx) {
        return true;
      }

      match ast.expr_data(object) {
        ExprData::Class(class) if class_member_access_may_have_side_effects(ctx, class) => {
          return true;
        }
        ExprData::ObjectExpression(object)
          if object_member_access_may_have_side_effects(ctx, object) =>
        {
          return true;
        }
        _ => {}
      }

      member.computed(ast) && property_key_may_have_side_effects(member.property(ast), ctx)
    }
    ExprData::TemplateLiteral(_)
    | ExprData::TaggedTemplateExpression(_)
    | ExprData::MetaProperty(_) => true,
    ExprData::AwaitExpression(_)
    | ExprData::YieldExpression(_)
    | ExprData::MemberExpression(_)
    | ExprData::Super(_)
    | ExprData::UpdateExpression(_)
    | ExprData::AssignmentExpression(_)
    | ExprData::ImportExpression(_) => true,
    ExprData::ChainExpression(chain) => match ast.expr_data(chain.expression(ast)) {
      ExprData::CallExpression(call) if is_pure_callee(call.callee(ast), ctx) => {
        arguments_may_have_side_effects(call.arguments(ast), ctx)
      }
      _ => true,
    },
    ExprData::NewExpression(new_expression)
      if is_pure_new_callee(new_expression.callee(ast), ctx) =>
    {
      arguments_may_have_side_effects(new_expression.arguments(ast), ctx)
    }
    ExprData::NewExpression(_) => true,
    ExprData::CallExpression(call) if is_pure_callee(call.callee(ast), ctx) => {
      arguments_may_have_side_effects(call.arguments(ast), ctx)
    }
    ExprData::CallExpression(_) => true,
    ExprData::SequenceExpression(sequence) => ast
      .nodes(sequence.expressions(ast))
      .any(|node| may_have_side_effects(node, ctx)),
    ExprData::ConditionalExpression(conditional) => {
      may_have_side_effects(conditional.test(ast), ctx)
        || may_have_side_effects(conditional.consequent(ast), ctx)
        || may_have_side_effects(conditional.alternate(ast), ctx)
    }
    ExprData::ObjectExpression(object) => {
      ast.nodes(object.properties(ast)).any(|property| {
        match ast.object_property_kind_data(property) {
          ObjectPropertyKindData::SpreadElement(_) => true,
          ObjectPropertyKindData::ObjectProperty(property) => {
            if property.shorthand(ast) {
              return false;
            }

            let key_has_side_effects =
              property.computed(ast) && property_key_may_have_side_effects(property.key(ast), ctx);
            if property.kind(ast) == PropertyKind::Init && !property.method(ast) {
              key_has_side_effects || may_have_side_effects(property.value(ast), ctx)
            } else {
              key_has_side_effects
            }
          }
        }
      })
    }
    ExprData::JsxElement(_) | ExprData::JsxFragment(_) => true,
  }
}

pub(super) fn binary_operator_may_have_side_effects(ast: &Ast<'_>, binary: BinaryExpression) -> bool {
  match binary.operator(ast) {
    BinaryOperator::StrictEqual | BinaryOperator::StrictNotEqual => false,
    BinaryOperator::Add
    | BinaryOperator::Subtract
    | BinaryOperator::Multiply
    | BinaryOperator::Divide
    | BinaryOperator::Modulo
    | BinaryOperator::Exponent
    | BinaryOperator::BitwiseAnd
    | BinaryOperator::BitwiseOr
    | BinaryOperator::BitwiseXor
    | BinaryOperator::LeftShift
    | BinaryOperator::RightShift
    | BinaryOperator::UnsignedRightShift
    | BinaryOperator::LessThan
    | BinaryOperator::LessThanOrEqual
    | BinaryOperator::GreaterThan
    | BinaryOperator::GreaterThanOrEqual
    | BinaryOperator::Equal
    | BinaryOperator::NotEqual => {
      !is_non_throwing_literal(ast, binary.left(ast))
        || !is_non_throwing_literal(ast, binary.right(ast))
    }
    _ => true,
  }
}

fn is_non_throwing_literal(ast: &Ast<'_>, expression: Expr) -> bool {
  match ast.expr_data(expression) {
    ExprData::StringLiteral(_)
    | ExprData::NumericLiteral(_)
    | ExprData::BooleanLiteral(_)
    | ExprData::NullLiteral(_) => true,
    ExprData::ParenthesizedExpression(parenthesized) => {
      is_non_throwing_literal(ast, parenthesized.expression(ast))
    }
    _ => false,
  }
}

fn is_pure_callee(expression: Expr, ctx: SideEffectsContext<'_, '_>) -> bool {
  if is_global_ref_to(expression, ctx, "Date") {
    return true;
  }

  let ast = ctx.ast;
  match ast.expr_data(expression) {
    ExprData::MemberExpression(member) if !member.computed(ast) => {
      let Some(property) = member.property(ast).as_identifier_name(ast) else {
        return false;
      };
      let property = ast.get_utf8(property.name(ast));
      let object = member.object(ast);
      if is_global_ref_to(object, ctx, "Math") {
        return is_pure_math_method(property);
      }
      match ast.expr_data(object) {
        ExprData::StringLiteral(_) => is_pure_string_method(property),
        ExprData::TemplateLiteral(template) if template.expressions(ast).is_empty() => {
          is_pure_string_method(property)
        }
        _ => false,
      }
    }
    ExprData::Function(function) => is_empty_function(ast, function),
    _ => false,
  }
}

fn is_unresolved_reference(semantic: &Semantic<'_>, identifier: IdentifierReference) -> bool {
  semantic
    .reference_of(identifier.node_id())
    .map(|reference| semantic.reference(reference))
    .is_some_and(|reference| reference.symbol.is_none())
}

fn unresolved_global_name<'a>(
  ast: &'a Ast<'_>,
  semantic: &Semantic<'_>,
  identifier: IdentifierReference,
) -> Option<&'a str> {
  is_unresolved_reference(semantic, identifier).then(|| ast.get_utf8(identifier.name(ast)))
}

fn global_name<'a>(ast: &'a Ast<'_>, semantic: &Semantic<'_>, expression: Expr) -> Option<&'a str> {
  let identifier = expression.as_identifier_reference(ast)?;
  unresolved_global_name(ast, semantic, identifier)
}

fn is_global_ref_to(expression: Expr, ctx: SideEffectsContext<'_, '_>, id: &str) -> bool {
  ctx.has_module_semantic && global_name(ctx.ast, ctx.semantic, expression) == Some(id)
}

fn arguments_may_have_side_effects(
  arguments: SubRange<Argument>,
  ctx: SideEffectsContext<'_, '_>,
) -> bool {
  ctx
    .ast
    .nodes(arguments)
    .any(|argument| match ctx.ast.argument_data(argument) {
      ArgumentData::Expr(expression) => may_have_side_effects(expression, ctx),
      ArgumentData::SpreadElement(_) => true,
    })
}

fn statement_may_have_side_effects(statement: Stmt, ctx: SideEffectsContext<'_, '_>) -> bool {
  let ast = ctx.ast;
  match ast.stmt_data(statement) {
    StmtData::BlockStatement(block) => ast
      .nodes(block.body(ast))
      .any(|node| statement_may_have_side_effects(node, ctx)),
    StmtData::EmptyStatement(_) => false,
    StmtData::LabeledStatement(labeled) => statement_may_have_side_effects(labeled.body(ast), ctx),
    StmtData::IfStatement(if_statement) => {
      may_have_side_effects(if_statement.test(ast), ctx)
        || statement_may_have_side_effects(if_statement.consequent(ast), ctx)
        || if_statement
          .alternate(ast)
          .is_some_and(|statement| statement_may_have_side_effects(statement, ctx))
    }
    StmtData::SwitchStatement(switch) => {
      may_have_side_effects(switch.discriminant(ast), ctx)
        || ast.nodes(switch.cases(ast)).any(|case| {
          case
            .test(ast)
            .is_some_and(|expression| may_have_side_effects(expression, ctx))
            || ast
              .nodes(case.consequent(ast))
              .any(|node| statement_may_have_side_effects(node, ctx))
        })
    }
    StmtData::TryStatement(try_statement) => {
      ast
        .nodes(try_statement.block(ast).body(ast))
        .any(|node| statement_may_have_side_effects(node, ctx))
        || try_statement.handler(ast).is_some_and(|handler| {
          ast
            .nodes(handler.body(ast).body(ast))
            .any(|node| statement_may_have_side_effects(node, ctx))
        })
        || try_statement.finalizer(ast).is_some_and(|finalizer| {
          ast
            .nodes(finalizer.body(ast))
            .any(|node| statement_may_have_side_effects(node, ctx))
        })
    }
    StmtData::Declaration(declaration) => match ast.decl_data(declaration) {
      DeclData::Class(class) => class_has_side_effects(ctx, class),
      DeclData::Function(_) => !ctx.in_strict,
      DeclData::VariableDeclaration(variable) => variable.kind(ast) == VariableKind::Var,
      _ => false,
    },
    StmtData::ExpressionStatement(expression) => {
      may_have_side_effects(expression.expression(ast), ctx)
    }
    _ => true,
  }
}

fn class_has_side_effects(ctx: SideEffectsContext<'_, '_>, class: Class) -> bool {
  let ast = ctx.ast;
  if class
    .super_class(ast)
    .is_some_and(|super_class| may_have_side_effects(super_class, ctx))
  {
    return true;
  }

  for member in ast.nodes(class.body(ast).body(ast)) {
    match ast.class_element_data(member) {
      ClassElementData::MethodDefinition(method) => {
        if method.computed(ast) && property_key_may_have_side_effects(method.key(ast), ctx) {
          return true;
        }
      }
      ClassElementData::TsMethodDefinition(method) => {
        if method.computed(ast) && property_key_may_have_side_effects(method.key(ast), ctx) {
          return true;
        }
      }
      ClassElementData::PropertyDefinition(property) => {
        if property.computed(ast) && property_key_may_have_side_effects(property.key(ast), ctx) {
          return true;
        }
        if property
          .value(ast)
          .is_some_and(|value| may_have_side_effects(value, ctx))
        {
          return true;
        }
      }
      ClassElementData::StaticBlock(block)
        if ast
          .nodes(block.body(ast))
          .any(|node| statement_may_have_side_effects(node, ctx)) =>
      {
        return true;
      }
      ClassElementData::StaticBlock(_) | ClassElementData::TsIndexSignature(_) => {}
    }
  }

  false
}

fn class_member_access_may_have_side_effects(
  ctx: SideEffectsContext<'_, '_>,
  class: Class,
) -> bool {
  let ast = ctx.ast;
  ast
    .nodes(class.body(ast).body(ast))
    .any(|member| match ast.class_element_data(member) {
      ClassElementData::MethodDefinition(method) => {
        method.r#static(ast)
          && matches!(
            method.kind(ast),
            MethodDefinitionKind::Get | MethodDefinitionKind::Set
          )
      }
      ClassElementData::TsMethodDefinition(method) => {
        method.r#static(ast)
          && matches!(
            method.kind(ast),
            MethodDefinitionKind::Get | MethodDefinitionKind::Set
          )
      }
      _ => false,
    })
}

fn object_member_access_may_have_side_effects(
  ctx: SideEffectsContext<'_, '_>,
  object: swc_next_ecma_ast::ObjectExpression,
) -> bool {
  let ast = ctx.ast;
  ast.nodes(object.properties(ast)).any(|property| {
    let ObjectPropertyKindData::ObjectProperty(property) = ast.object_property_kind_data(property)
    else {
      return true;
    };
    if property.computed(ast) || property.method(ast) || property.kind(ast) != PropertyKind::Init {
      return true;
    }
    property_key_is(ast, property.key(ast), "__proto__")
  })
}

fn property_key_may_have_side_effects(key: PropertyKey, ctx: SideEffectsContext<'_, '_>) -> bool {
  match classify_property_key(ctx.ast, key) {
    PropertyKeyValue::OtherExpr(expression) => may_have_side_effects(expression, ctx),
    _ => false,
  }
}

pub(super) fn property_key_is(ast: &Ast<'_>, key: PropertyKey, expected: &str) -> bool {
  match classify_property_key(ast, key) {
    PropertyKeyValue::IdentifierName(identifier) => ast.get_utf8(identifier.name(ast)) == expected,
    PropertyKeyValue::StringLiteral(string) => {
      ast.get_wtf8(string.value(ast)).as_str() == Some(expected)
    }
    _ => false,
  }
}

fn is_pure_new_callee(expression: Expr, ctx: SideEffectsContext<'_, '_>) -> bool {
  let ast = ctx.ast;
  match ast.expr_data(expression) {
    ExprData::Function(function) => is_empty_function(ast, function),
    ExprData::Class(class) => {
      if class.super_class(ast).is_some() || class_has_side_effects(ctx, class) {
        return false;
      }

      for member in ast.nodes(class.body(ast).body(ast)) {
        match ast.class_element_data(member) {
          ClassElementData::PropertyDefinition(property) if !property.r#static(ast) => {
            return false;
          }
          ClassElementData::MethodDefinition(method)
            if method.kind(ast) == MethodDefinitionKind::Constructor
              && !method.value(ast).body(ast).body(ast).is_empty() =>
          {
            return false;
          }
          _ => {}
        }
      }

      true
    }
    _ => false,
  }
}

fn is_empty_function(ast: &Ast<'_>, function: Function) -> bool {
  formal_parameters_are_simple_identifiers(ast, function.params(ast))
    && function.body(ast).body(ast).is_empty()
}

fn is_pure_string_method(method: &str) -> bool {
  matches!(
    method,
    "charAt"
      | "charCodeAt"
      | "concat"
      | "endsWith"
      | "includes"
      | "indexOf"
      | "lastIndexOf"
      | "localeCompare"
      | "slice"
      | "split"
      | "startsWith"
      | "substr"
      | "substring"
      | "toLocaleLowerCase"
      | "toLocaleUpperCase"
      | "toLowerCase"
      | "toString"
      | "toUpperCase"
      | "trim"
      | "trimEnd"
      | "trimStart"
  )
}

// Known pure built-in global calls and constructors for module-evaluation
// side-effect analysis.
//
// Calls and `new` expressions of these globals count as side-effect-free even
// when they can throw on invalid input, such as `new WeakSet([1])` or
// `decodeURIComponent("%")`.

enum PureGlobalConstructor {
  AnyArgs,
  OptionalArray,
  OptionalArrayOfArrays,
  OptionalString,
  OptionalNumberOrArray,
}

pub(super) fn pure_global_call_arguments(
  ast: &Ast<'_>,
  semantic: &Semantic<'_>,
  expression: Expr,
) -> Option<SubRange<Argument>> {
  match ast.expr_data(expression) {
    ExprData::NewExpression(new_expression) => {
      is_pure_global_new(ast, semantic, new_expression).then(|| new_expression.arguments(ast))
    }
    ExprData::CallExpression(call) => {
      is_pure_global_callee(ast, semantic, call.callee(ast)).then(|| call.arguments(ast))
    }
    ExprData::ChainExpression(chain) => {
      let call = chain.expression(ast).as_call_expression(ast)?;
      is_pure_global_callee(ast, semantic, call.callee(ast)).then(|| call.arguments(ast))
    }
    _ => None,
  }
}

fn is_pure_global_callee(ast: &Ast<'_>, semantic: &Semantic<'_>, callee: Expr) -> bool {
  match ast.expr_data(callee) {
    ExprData::IdentifierReference(identifier) => {
      unresolved_global_name(ast, semantic, identifier).is_some_and(is_pure_global_function)
    }
    ExprData::MemberExpression(member) if !member.computed(ast) => {
      let Some(property) = member.property(ast).as_identifier_name(ast) else {
        return false;
      };
      global_name(ast, semantic, member.object(ast))
        .is_some_and(|object| is_pure_global_method(object, ast.get_utf8(property.name(ast))))
    }
    _ => false,
  }
}

fn is_pure_global_new(
  ast: &Ast<'_>,
  semantic: &Semantic<'_>,
  new_expression: NewExpression,
) -> bool {
  let Some(name) = global_name(ast, semantic, new_expression.callee(ast)) else {
    return false;
  };
  let Some(kind) = classify_pure_global_constructor(name) else {
    return false;
  };
  if matches!(kind, PureGlobalConstructor::AnyArgs) {
    return true;
  }
  let Some(first) = ast.first(new_expression.arguments(ast)) else {
    return true;
  };
  let Some(first) = first.as_expr(ast) else {
    return false;
  };
  match kind {
    PureGlobalConstructor::AnyArgs => unreachable!(),
    PureGlobalConstructor::OptionalArray => first.as_array_expression(ast).is_some(),
    PureGlobalConstructor::OptionalArrayOfArrays => first
      .as_array_expression(ast)
      .is_some_and(|array| is_array_of_arrays(ast, array)),
    PureGlobalConstructor::OptionalString => first.as_string_literal(ast).is_some(),
    PureGlobalConstructor::OptionalNumberOrArray => {
      first.is_numeric_literal(ast) || first.as_array_expression(ast).is_some()
    }
  }
}

fn is_array_of_arrays(ast: &Ast<'_>, array: ArrayExpression) -> bool {
  ast.optional_nodes(array.elements(ast)).all(|element| {
    element
      .and_then(|element| element.as_expr(ast))
      .is_some_and(|entry| entry.as_array_expression(ast).is_some())
  })
}

fn is_pure_math_method(method: &str) -> bool {
  matches!(
    method,
    "abs"
      | "acos"
      | "acosh"
      | "asin"
      | "asinh"
      | "atan"
      | "atan2"
      | "atanh"
      | "cbrt"
      | "ceil"
      | "clz32"
      | "cos"
      | "cosh"
      | "exp"
      | "expm1"
      | "f16round"
      | "floor"
      | "fround"
      | "hypot"
      | "imul"
      | "log"
      | "log10"
      | "log1p"
      | "log2"
      | "max"
      | "min"
      | "pow"
      | "random"
      | "round"
      | "sign"
      | "sin"
      | "sinh"
      | "sqrt"
      | "tan"
      | "tanh"
      | "trunc"
  )
}

fn is_pure_global_function(name: &str) -> bool {
  matches!(
    name,
    "Boolean"
      | "Date"
      | "Number"
      | "Object"
      | "String"
      | "Symbol"
      | "decodeURI"
      | "decodeURIComponent"
      | "encodeURI"
      | "encodeURIComponent"
      | "isFinite"
      | "isNaN"
      | "parseFloat"
      | "parseInt"
  )
}

fn is_pure_global_method(object: &str, method: &str) -> bool {
  match object {
    "Array" => matches!(method, "isArray" | "of"),
    "Math" => is_pure_math_method(method),
    "Number" => matches!(
      method,
      "isFinite" | "isInteger" | "isNaN" | "isSafeInteger" | "parseFloat" | "parseInt"
    ),
    "Object" => matches!(
      method,
      "entries"
        | "getOwnPropertyDescriptor"
        | "getOwnPropertyDescriptors"
        | "getOwnPropertyNames"
        | "getOwnPropertySymbols"
        | "getPrototypeOf"
        | "hasOwn"
        | "is"
        | "isExtensible"
        | "isFrozen"
        | "isSealed"
        | "keys"
        | "values"
    ),
    "String" => matches!(method, "fromCharCode" | "fromCodePoint"),
    "Symbol" => matches!(method, "for" | "keyFor"),
    _ => false,
  }
}

fn classify_pure_global_constructor(name: &str) -> Option<PureGlobalConstructor> {
  match name {
    "Array" | "ArrayBuffer" | "Boolean" | "DataView" | "Date" | "Error" | "EvalError"
    | "Number" | "Object" | "RangeError" | "ReferenceError" | "RegExp" | "String"
    | "SyntaxError" | "TypeError" | "URIError" => Some(PureGlobalConstructor::AnyArgs),
    "Set" | "WeakSet" => Some(PureGlobalConstructor::OptionalArray),
    "Map" | "WeakMap" => Some(PureGlobalConstructor::OptionalArrayOfArrays),
    "URLSearchParams" => Some(PureGlobalConstructor::OptionalString),
    "BigInt64Array" | "BigUint64Array" | "Float16Array" | "Float32Array" | "Float64Array"
    | "Int8Array" | "Int16Array" | "Int32Array" | "Uint8Array" | "Uint8ClampedArray"
    | "Uint16Array" | "Uint32Array" => Some(PureGlobalConstructor::OptionalNumberOrArray),
    _ => None,
  }
}
