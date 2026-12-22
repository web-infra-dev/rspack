pub(crate) use css_module_lexer::{
  Dependency, DependencyContext, ImportAttributes, Lexer, LocalIdentKind, Mode, ModeData, Range,
  SelectorIdentKind, SelectorScope, UrlRangeKind, Warning, WarningKind, collect_dependencies,
  lex_dependencies,
};
pub(crate) use indoc::indoc;
pub(crate) use smallvec::SmallVec;

pub(crate) fn assert_warning(input: &str, warning: &Warning, range_content: &str) {
  assert_eq!(
    Lexer::slice_range(input, warning.range()).expect("test setup must produce the expected value"),
    range_content
  );
}

pub(crate) fn assert_url_dependency(
  input: &str,
  dependency: &Dependency,
  request: &str,
  kind: UrlRangeKind,
  range_content: &str,
) {
  let Dependency::Url {
    request: req,
    range,
    kind: k,
    ..
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*req, request);
  assert_eq!(*k, kind);
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    range_content
  );
}

pub(crate) type ResolvedImport<'context, 's> =
  (&'s str, &'context Range, &'context ImportAttributes<'s>);

pub(crate) fn assert_import_dependency(
  input: &str,
  (actual_request, range, attributes): ResolvedImport<'_, '_>,
  request: &str,
  layer: Option<&str>,
  supports: Option<&str>,
  media: Option<&str>,
  range_content: &str,
) {
  assert_eq!(actual_request, request);
  assert_eq!(attributes.layer(), layer);
  assert_eq!(attributes.supports(), supports);
  assert_eq!(attributes.media(), media);
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    range_content
  );
}

pub(crate) fn import_dependency<'context, 's>(
  context: &'context DependencyContext<'s>,
  dependency_index: usize,
) -> ResolvedImport<'context, 's> {
  let Dependency::Import {
    request,
    range,
    attributes,
    ..
  } = &context[dependency_index]
  else {
    panic!("unexpected dependency");
  };
  (*request, range, context.import_attributes(*attributes))
}

pub(crate) fn assert_icss_import_url_dependency(
  input: &str,
  dependency: &Dependency,
  name: &str,
  range_content: &str,
  name_range_content: &str,
) {
  let Dependency::ICSSImportUrl {
    name: actual_name,
    range,
    name_range,
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_name, name);
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    range_content
  );
  assert_eq!(
    Lexer::slice_range(input, name_range).expect("test setup must produce the expected value"),
    name_range_content
  );
}

pub(crate) fn assert_local_class_dependency(
  input: &str,
  dependency: &Dependency,
  name: &str,
  explicit: bool,
) {
  let Dependency::SelectorIdent {
    kind: SelectorIdentKind::Class,
    scope: SelectorScope::Local {
      explicit: actual_explicit,
    },
    name: actual_name,
    range,
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_name, name);
  assert_eq!(*actual_explicit, explicit);
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    name
  );
}

pub(crate) fn assert_local_id_dependency(
  input: &str,
  dependency: &Dependency,
  name: &str,
  explicit: bool,
) {
  let Dependency::SelectorIdent {
    kind: SelectorIdentKind::Id,
    scope: SelectorScope::Local {
      explicit: actual_explicit,
    },
    name: actual_name,
    range,
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_name, name);
  assert_eq!(*actual_explicit, explicit);
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    name
  );
}

pub(crate) fn assert_global_class_dependency(input: &str, dependency: &Dependency, name: &str) {
  let Dependency::SelectorIdent {
    kind: SelectorIdentKind::Class,
    scope: SelectorScope::Global,
    name: actual_name,
    range,
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_name, name);
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    name
  );
}

pub(crate) fn assert_global_id_dependency(input: &str, dependency: &Dependency, name: &str) {
  let Dependency::SelectorIdent {
    kind: SelectorIdentKind::Id,
    scope: SelectorScope::Global,
    name: actual_name,
    range,
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_name, name);
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    name
  );
}

pub(crate) fn assert_local_var_dependency(
  input: &str,
  dependency: &Dependency,
  name: &str,
  from: Option<&str>,
) {
  let Dependency::LocalVar {
    name: actual_name,
    range,
    from: actual_from,
    from_is_global,
    from_end,
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_name, name);
  assert_eq!(*actual_from, from);
  assert_eq!(*from_is_global, from == Some("global"));
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    format!("--{name}")
  );
  if let Some(expected_from) = from {
    assert!(*from_end > range.end);
    let from_clause = Lexer::slice_range(input, &Range::new(range.end, *from_end))
      .expect("test setup must produce the expected from clause");
    assert!(from_clause.ends_with(expected_from));
  } else {
    assert_eq!(*from_end, range.end);
  }
}

pub(crate) fn assert_local_ident_dependency(
  input: &str,
  dependency: &Dependency,
  kind: LocalIdentKind,
  name: &str,
) {
  let Dependency::LocalIdent {
    kind: actual_kind,
    name: actual_name,
    range,
  } = dependency
  else {
    panic!("unexpected dependency: {dependency:?}");
  };
  assert_eq!(*actual_kind, kind);
  assert_eq!(*actual_name, name);
  let expected = if kind.is_dashed() {
    format!("--{name}")
  } else {
    name.to_string()
  };
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    expected
  );
}

pub(crate) fn assert_local_ident_decl_dependency(
  input: &str,
  dependency: &Dependency,
  kind: LocalIdentKind,
  name: &str,
) {
  let Dependency::LocalIdentDecl {
    kind: actual_kind,
    name: actual_name,
    range,
  } = dependency
  else {
    panic!("unexpected dependency: {dependency:?}");
  };
  assert_eq!(*actual_kind, kind);
  assert_eq!(*actual_name, name);
  let expected = if kind.is_dashed() {
    format!("--{name}")
  } else {
    name.to_string()
  };
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    expected
  );
}

macro_rules! define_ident_assert {
  ($fn_name:ident, $kind:expr) => {
    pub(crate) fn $fn_name(input: &str, dependency: &Dependency, name: &str) {
      assert_local_ident_dependency(input, dependency, $kind, name);
    }
  };
}

macro_rules! define_ident_decl_assert {
  ($fn_name:ident, $kind:expr) => {
    pub(crate) fn $fn_name(input: &str, dependency: &Dependency, name: &str) {
      assert_local_ident_decl_dependency(input, dependency, $kind, name);
    }
  };
}

define_ident_decl_assert!(assert_local_var_decl_dependency, LocalIdentKind::Var);
define_ident_decl_assert!(
  assert_local_keyframes_decl_dependency,
  LocalIdentKind::Keyframes
);
define_ident_assert!(assert_local_keyframes_dependency, LocalIdentKind::Keyframes);
define_ident_decl_assert!(
  assert_local_counter_style_decl_dependency,
  LocalIdentKind::CounterStyle
);
define_ident_assert!(
  assert_local_counter_style_dependency,
  LocalIdentKind::CounterStyle
);
define_ident_decl_assert!(
  assert_local_font_palette_decl_dependency,
  LocalIdentKind::FontPalette
);
define_ident_assert!(
  assert_local_font_palette_dependency,
  LocalIdentKind::FontPalette
);
define_ident_assert!(assert_local_container_dependency, LocalIdentKind::Container);
define_ident_decl_assert!(
  assert_local_container_decl_dependency,
  LocalIdentKind::Container
);
define_ident_assert!(assert_local_function_dependency, LocalIdentKind::Function);
define_ident_decl_assert!(
  assert_local_function_decl_dependency,
  LocalIdentKind::Function
);
define_ident_assert!(assert_local_grid_dependency, LocalIdentKind::Grid);
define_ident_decl_assert!(assert_local_grid_decl_dependency, LocalIdentKind::Grid);

pub(crate) fn assert_composes_dependency(
  input: &str,
  context: &DependencyContext,
  dependency: &Dependency,
  local_classes: &str,
  names: &str,
  from: Option<&str>,
  range_content: &str,
) {
  let Dependency::Composes {
    local_classes: actual_local_classes,
    names: actual_names,
    from: actual_from,
    range,
    ..
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(
    context
      .composes_local_classes(*actual_local_classes)
      .iter()
      .copied()
      .collect::<SmallVec<[&str; 2]>>(),
    local_classes.split(' ').collect::<SmallVec<[&str; 2]>>()
  );
  assert_eq!(
    context
      .composes_names(*actual_names)
      .iter()
      .copied()
      .collect::<SmallVec<[&str; 2]>>(),
    names.split(' ').collect::<SmallVec<[&str; 2]>>()
  );
  assert_eq!(*actual_from, from);
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    range_content
  );
}

pub(crate) fn assert_replace_dependency(
  input: &str,
  dependency: &Dependency,
  content: &str,
  range_content: &str,
) {
  let Dependency::Replace {
    content: actual_content,
    range,
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_content, content);
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    range_content
  );
}

pub(crate) fn assert_charset_dependency(
  input: &str,
  dependency: &Dependency,
  value: &str,
  range_content: &str,
) {
  let Dependency::Charset {
    value: actual_value,
    range,
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_value, value);
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    range_content
  );
}

pub(crate) fn assert_icss_import_from_dependency(
  _input: &str,
  dependency: &Dependency,
  path: &str,
) {
  let Dependency::ICSSImportFrom { path: actual_path } = dependency else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_path, path);
}

pub(crate) fn assert_icss_import_value_dependency(
  _input: &str,
  dependency: &Dependency,
  prop: &str,
  value: &str,
) {
  let Dependency::ICSSImportValue {
    prop: actual_prop,
    value: actual_value,
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_prop, prop);
  assert_eq!(*actual_value, value);
}

pub(crate) fn assert_icss_export_value_dependency(
  _input: &str,
  dependency: &Dependency,
  prop: &str,
  value: &str,
) {
  let Dependency::ICSSExportValue {
    prop: actual_prop,
    value: actual_value,
    ..
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_prop, prop);
  assert_eq!(*actual_value, value);
}

pub(crate) fn assert_icss_symbol_dependency(
  input: &str,
  dependency: &Dependency,
  name: &str,
  range_content: &str,
) {
  let Dependency::ICSSSymbol {
    name: actual_name,
    range,
  } = dependency
  else {
    panic!("unexpected dependency");
  };
  assert_eq!(*actual_name, name);
  assert_eq!(
    Lexer::slice_range(input, range).expect("test setup must produce the expected value"),
    range_content
  );
}
