use rspack_util::fx_hash::FxLinkedHashMap;

use super::{
  Alias, AliasFields, ByDependency, ConditionNames, DependencyCategoryStr, DescriptionFiles,
  EnforceExtension, ExportsFields, ExtensionAlias, Extensions, Fallback, FullySpecified,
  ImportsFields, MainFields, MainFiles, Modules, PreferAbsolute, PreferRelative, Resolve,
  Restrictions, Roots, Symlink, TsconfigOptions,
  value_type::{GetValueType, ValueType},
};

pub(super) fn merge_resolve(first: Resolve, second: Resolve) -> Resolve {
  _merge_resolve(first, second)
}

fn is_empty(resolve: &Resolve) -> bool {
  macro_rules! is_none {
    ($ident: ident) => {
      resolve.$ident.is_none()
    };
  }

  is_none!(extensions)
    && is_none!(alias)
    && is_none!(prefer_relative)
    && is_none!(prefer_absolute)
    && is_none!(symlinks)
    && is_none!(main_files)
    && is_none!(main_fields)
    && is_none!(condition_names)
    && is_none!(modules)
    && is_none!(fallback)
    && is_none!(fully_specified)
    && is_none!(exports_fields)
    && is_none!(imports_fields)
    && is_none!(description_files)
    && is_none!(enforce_extension)
    && is_none!(extension_alias)
    && is_none!(alias_fields)
    && is_none!(restrictions)
    && is_none!(roots)
    && is_none!(tsconfig)
    && is_none!(package_map)
    && is_none!(by_dependency)
}

#[derive(Default, Debug)]
struct Entry<T> {
  base: Option<T>,
  by_values: Option<ByValues<T>>,
}

#[derive(Debug)]
struct ResolveWithEntry {
  extensions: Entry<Extensions>,
  alias: Entry<Alias>,
  prefer_relative: Entry<PreferRelative>,
  prefer_absolute: Entry<PreferAbsolute>,
  symlinks: Entry<Symlink>,
  main_files: Entry<MainFiles>,
  main_fields: Entry<MainFields>,
  condition_names: Entry<ConditionNames>,
  modules: Entry<Modules>,
  fallback: Entry<Fallback>,
  tsconfig: Entry<TsconfigOptions>,
  fully_specified: Entry<FullySpecified>,
  exports_fields: Entry<ExportsFields>,
  imports_fields: Entry<ImportsFields>,
  description_files: Entry<DescriptionFiles>,
  enforce_extension: Entry<EnforceExtension>,
  extension_alias: Entry<ExtensionAlias>,
  alias_fields: Entry<AliasFields>,
  restrictions: Entry<Restrictions>,
  roots: Entry<Roots>,
  pnp: Entry<bool>,
}

fn parse_resolve(resolve: Resolve) -> ResolveWithEntry {
  macro_rules! entry {
    ($ident: ident) => {
      Entry {
        base: resolve.$ident,
        by_values: None,
      }
    };
  }
  let mut res = ResolveWithEntry {
    extensions: entry!(extensions),
    alias: entry!(alias),
    prefer_relative: entry!(prefer_relative),
    prefer_absolute: entry!(prefer_absolute),
    symlinks: entry!(symlinks),
    main_files: entry!(main_files),
    main_fields: entry!(main_fields),
    condition_names: entry!(condition_names),
    modules: entry!(modules),
    fallback: entry!(fallback),
    tsconfig: entry!(tsconfig),
    fully_specified: entry!(fully_specified),
    exports_fields: entry!(exports_fields),
    imports_fields: entry!(imports_fields),
    description_files: entry!(description_files),
    enforce_extension: entry!(enforce_extension),
    extension_alias: entry!(extension_alias),
    alias_fields: entry!(alias_fields),
    restrictions: entry!(restrictions),
    roots: entry!(roots),
    pnp: entry!(pnp),
  };
  let Some(by_dependency) = resolve.by_dependency else {
    return res;
  };
  let mut by_dependency = by_dependency;

  // All fields use the same category order. Only the default entry needs the full list.
  let keys: Vec<_> = by_dependency.0.keys().cloned().collect();
  macro_rules! update_by_value {
    ($ident:ident) => {
      update_by_value!($ident, |value: Option<&_>| value.is_some());
    };
    ($ident:ident, $include:expr) => {
      res.$ident.by_values = collect_by_values(&mut by_dependency, &keys, |resolve| {
        let value = &mut resolve.$ident;
        if $include(value.as_ref()) {
          value.take()
        } else {
          None
        }
      });
    };
  }
  update_by_value!(extensions);
  update_by_value!(
    alias,
    |i: Option<&Alias>| matches!(i, Some(Alias::MergeAlias(i)) if !i.is_empty())
  );
  update_by_value!(prefer_relative);
  update_by_value!(prefer_absolute);
  update_by_value!(symlinks);
  update_by_value!(main_files);
  update_by_value!(main_fields);
  update_by_value!(condition_names);
  update_by_value!(modules);
  update_by_value!(
    fallback,
    |i: Option<&Alias>| matches!(i, Some(Alias::MergeAlias(i)) if !i.is_empty())
  );
  update_by_value!(fully_specified);
  update_by_value!(exports_fields);
  update_by_value!(imports_fields);
  update_by_value!(description_files);
  update_by_value!(enforce_extension);
  update_by_value!(
    extension_alias,
    |i: Option<&ExtensionAlias>| matches!(i, Some(i) if !i.is_empty())
  );
  update_by_value!(alias_fields);
  update_by_value!(restrictions);
  update_by_value!(roots);
  update_by_value!(tsconfig);

  res
}

type ByValues<T> = FxLinkedHashMap<DependencyCategoryStr, Option<T>>;

// Keep the field projection small and share the map-building loop across fields of the same type.
fn collect_by_values<T>(
  by_dependency: &mut ByDependency,
  keys: &[DependencyCategoryStr],
  take: fn(&mut Resolve) -> Option<T>,
) -> Option<ByValues<T>> {
  let mut values = FxLinkedHashMap::default();
  for (key, resolve) in by_dependency.0.iter_mut() {
    if let Some(value) = take(resolve) {
      values.insert(key.clone(), Some(value));
    }
    if key == "default" {
      for other in keys {
        if !values.contains_key(other) {
          values.insert(other.clone(), None);
        }
      }
    }
  }
  (!values.is_empty()).then_some(values)
}

fn overwrite<T, F>(a: Option<T>, b: Option<T>, f: F) -> Option<T>
where
  F: FnOnce(T, T) -> T,
{
  match (a, b) {
    (Some(a), Some(b)) => Some(f(a, b)),
    (Some(a), None) => Some(a),
    (None, Some(b)) => Some(b),
    (None, None) => None,
  }
}

fn get_from_by_values<T: Clone>(values: &ByValues<T>, key: &str) -> Option<Option<T>> {
  // An explicit None still overrides the default.
  values.get(key).or_else(|| values.get("default")).cloned()
}

fn merge_by_values<T: Clone>(
  mut values: ByValues<T>,
  overrides: ByValues<T>,
  merge: impl Fn(T, T) -> T + Copy,
) -> ByValues<T> {
  for (key, value) in overrides {
    let previous = get_from_by_values(&values, &key).unwrap_or_default();
    values.insert(key, overwrite(previous, value, merge));
  }
  values
}

fn merge_entry<T: Clone>(
  first: Entry<T>,
  second: Entry<T>,
  value_type: ValueType,
  merge_base: impl FnOnce(&ByValues<T>) -> bool,
  merge: impl Fn(T, T) -> T + Copy,
) -> Entry<T> {
  if second.base.is_none() {
    let by_values = match (first.by_values, second.by_values) {
      (Some(values), Some(overrides)) => Some(merge_by_values(values, overrides, merge)),
      (values, overrides) => values.or(overrides),
    };
    return Entry {
      base: first.base,
      by_values,
    };
  }
  if matches!(value_type, ValueType::Atom) {
    return Entry {
      base: second.base,
      by_values: None,
    };
  }
  let Some(mut values) = first.by_values else {
    return Entry {
      base: overwrite(first.base, second.base, merge),
      by_values: second.by_values,
    };
  };
  let needs_base = merge_base(&values);
  for value in values.values_mut() {
    *value = overwrite(value.take(), second.base.clone(), merge);
  }
  let base = if needs_base {
    overwrite(first.base, second.base, merge)
  } else {
    if !values.contains_key("default") {
      values.insert("default".into(), second.base);
    }
    first.base
  };
  if let Some(overrides) = second.by_values {
    values = merge_by_values(values, overrides, merge);
  }
  Entry {
    base,
    by_values: Some(values),
  }
}

fn merge_strings(first: Entry<Vec<String>>, second: Entry<Vec<String>>) -> Entry<Vec<String>> {
  let value_type = second.base.get_value_type();
  merge_entry(
    first,
    second,
    value_type,
    |values| {
      values
        .values()
        .all(|value| !matches!(value.get_value_type(), ValueType::Extend))
    },
    normalize_string_array,
  )
}

fn merge_flag(first: Entry<bool>, second: Entry<bool>) -> Entry<bool> {
  let value_type = second.base.get_value_type();
  merge_entry(first, second, value_type, |_| true, |_, b| b)
}

fn merge_alias(first: Entry<Alias>, second: Entry<Alias>) -> Entry<Alias> {
  let value_type = second.base.get_value_type();
  merge_entry(first, second, value_type, |_| false, extend_alias)
}

fn merge_other<T: Clone>(first: Entry<T>, second: Entry<T>) -> Entry<T> {
  merge_entry(first, second, ValueType::Other, |_| false, |_, b| b)
}

// Shared by all fields. An occupied hashlink entry must keep its position.
#[inline(never)]
fn ensure_category(
  by_dependency: &mut FxLinkedHashMap<DependencyCategoryStr, Resolve>,
  key: &DependencyCategoryStr,
) {
  if let hashlink::linked_hash_map::RawEntryMut::Vacant(entry) =
    by_dependency.raw_entry_mut().from_key(key)
  {
    entry.insert(key.clone(), Resolve::default());
  }
}

fn _merge_resolve(mut first: Resolve, mut second: Resolve) -> Resolve {
  // The package map is not merged by dependency category, like `pnp`.
  let package_map = second.package_map.take().or(first.package_map.take());
  let first = parse_resolve(first);
  let second = parse_resolve(second);

  let result_entry = ResolveWithEntry {
    pnp: merge_flag(first.pnp, second.pnp),
    prefer_relative: merge_flag(first.prefer_relative, second.prefer_relative),
    prefer_absolute: merge_flag(first.prefer_absolute, second.prefer_absolute),
    symlinks: merge_flag(first.symlinks, second.symlinks),
    fully_specified: merge_flag(first.fully_specified, second.fully_specified),
    enforce_extension: merge_flag(first.enforce_extension, second.enforce_extension),
    extensions: merge_strings(first.extensions, second.extensions),
    main_files: merge_strings(first.main_files, second.main_files),
    main_fields: merge_strings(first.main_fields, second.main_fields),
    condition_names: merge_strings(first.condition_names, second.condition_names),
    modules: merge_strings(first.modules, second.modules),
    description_files: merge_strings(first.description_files, second.description_files),
    fallback: merge_alias(first.fallback, second.fallback),
    alias: merge_alias(first.alias, second.alias),
    exports_fields: merge_other(first.exports_fields, second.exports_fields),
    imports_fields: merge_other(first.imports_fields, second.imports_fields),
    tsconfig: merge_other(first.tsconfig, second.tsconfig),
    alias_fields: merge_other(first.alias_fields, second.alias_fields),
    restrictions: merge_other(first.restrictions, second.restrictions),
    roots: merge_other(first.roots, second.roots),
    extension_alias: merge_entry(
      first.extension_alias,
      second.extension_alias,
      ValueType::Other,
      |_| false,
      extend_extension_alias,
    ),
  };

  let mut by_dependency: FxLinkedHashMap<DependencyCategoryStr, Resolve> =
    FxLinkedHashMap::default();

  macro_rules! setup_by_values {
    ($ident: ident) => {
      if let Some(by_values) = &result_entry.$ident.by_values {
        for key in by_values.keys() {
          ensure_category(&mut by_dependency, key);
        }
      }
    };
  }

  setup_by_values!(extensions);
  setup_by_values!(alias);
  setup_by_values!(prefer_relative);
  setup_by_values!(prefer_absolute);
  setup_by_values!(symlinks);
  setup_by_values!(main_files);
  setup_by_values!(main_fields);
  setup_by_values!(condition_names);
  setup_by_values!(tsconfig);
  setup_by_values!(modules);
  setup_by_values!(fallback);
  setup_by_values!(fully_specified);
  setup_by_values!(exports_fields);
  setup_by_values!(imports_fields);
  setup_by_values!(description_files);
  setup_by_values!(enforce_extension);
  setup_by_values!(extension_alias);
  setup_by_values!(alias_fields);
  setup_by_values!(restrictions);
  setup_by_values!(roots);

  macro_rules! to_resolve {
    ($ident: ident) => {
      if let Some(by_values) = result_entry.$ident.by_values {
        for (key, resolve) in by_dependency.iter_mut() {
          if let Some(value) = get_from_by_values(&by_values, key) {
            resolve.$ident = value;
          }
        }
      }
    };
  }

  to_resolve!(extensions);
  to_resolve!(alias);
  to_resolve!(prefer_relative);
  to_resolve!(prefer_absolute);
  to_resolve!(symlinks);
  to_resolve!(main_files);
  to_resolve!(main_fields);
  to_resolve!(condition_names);
  to_resolve!(tsconfig);
  to_resolve!(modules);
  to_resolve!(fallback);
  to_resolve!(fully_specified);
  to_resolve!(exports_fields);
  to_resolve!(imports_fields);
  to_resolve!(description_files);
  to_resolve!(enforce_extension);
  to_resolve!(extension_alias);
  to_resolve!(alias_fields);
  to_resolve!(restrictions);
  to_resolve!(roots);

  let by_dependency = if by_dependency.iter().all(|(_, by_value)| is_empty(by_value)) {
    None
  } else {
    Some(ByDependency(by_dependency))
  };

  Resolve {
    by_dependency,
    extensions: result_entry.extensions.base,
    alias: result_entry.alias.base,
    prefer_relative: result_entry.prefer_relative.base,
    prefer_absolute: result_entry.prefer_absolute.base,
    symlinks: result_entry.symlinks.base,
    main_files: result_entry.main_files.base,
    main_fields: result_entry.main_fields.base,
    condition_names: result_entry.condition_names.base,
    tsconfig: result_entry.tsconfig.base,
    modules: result_entry.modules.base,
    fallback: result_entry.fallback.base,
    fully_specified: result_entry.fully_specified.base,
    exports_fields: result_entry.exports_fields.base,
    imports_fields: result_entry.imports_fields.base,
    description_files: result_entry.description_files.base,
    enforce_extension: result_entry.enforce_extension.base,
    extension_alias: result_entry.extension_alias.base,
    alias_fields: result_entry.alias_fields.base,
    restrictions: result_entry.restrictions.base,
    roots: result_entry.roots.base,
    pnp: result_entry.pnp.base,
    package_map,
    builtin_modules: false,
  }
}

fn normalize_string_array(a: Vec<String>, mut b: Vec<String>) -> Vec<String> {
  if a.is_empty() {
    b.retain(|item| item != "...");
    return b;
  }
  let Some(last) = b.iter().rposition(|item| item == "...") else {
    return b;
  };
  if b.len() == 1 {
    return a;
  }

  // Earlier placeholders need copies, but the last one can take ownership.
  let mut result = Vec::with_capacity(b.len() - 1 + a.len());
  let mut items = b.into_iter();
  for item in items.by_ref().take(last) {
    if item == "..." {
      result.extend(a.iter().cloned());
    } else {
      result.push(item);
    }
  }
  result.extend(a);
  result.extend(items.skip(1));
  result
}

fn extend_alias(a: Alias, b: Alias) -> Alias {
  match (a, b) {
    (Alias::MergeAlias(mut a), Alias::MergeAlias(b)) => {
      for (key, value) in b {
        if let Some((_, v)) = a.iter_mut().find(|(k, _)| *k == key) {
          *v = value;
        } else {
          a.push((key, value));
        }
      }
      Alias::MergeAlias(a)
    }
    (_, b) => b,
  }
}

fn extend_extension_alias(mut a: ExtensionAlias, b: ExtensionAlias) -> ExtensionAlias {
  for (key, value) in b {
    if let Some((_, v)) = a.iter_mut().find(|(k, _)| *k == key) {
      *v = value;
    } else {
      a.push((key, value));
    }
  }
  a
}

#[cfg(test)]
mod test {
  use super::*;
  use crate::AliasMap;

  fn string_list(a: &[&str]) -> Option<Vec<String>> {
    Some(a.iter().map(|s| (*s).to_string()).collect())
  }

  fn first_case_1() -> Resolve {
    Resolve {
      extensions: string_list(&["1"]),
      ..Default::default()
    }
  }

  fn first_case_2() -> Resolve {
    Resolve {
      extensions: string_list(&["1"]),
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          extensions: string_list(&["5"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    }
  }

  fn first_case_3() -> Resolve {
    Resolve {
      extensions: string_list(&["1"]),
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          extensions: string_list(&["5", "...", "6"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    }
  }

  fn first_case_4() -> Resolve {
    Resolve {
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          extensions: string_list(&["5"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    }
  }

  fn first_case_5() -> Resolve {
    Resolve {
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          extensions: string_list(&["5", "...", "6"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    }
  }

  fn first_case_6() -> Resolve {
    Resolve {
      extensions: string_list(&["1", "...", "2"]),
      ..Default::default()
    }
  }

  fn first_case_7() -> Resolve {
    Resolve {
      extensions: string_list(&["1", "...", "2"]),
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          extensions: string_list(&["5"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    }
  }

  fn first_case_8() -> Resolve {
    Resolve {
      extensions: string_list(&["1", "...", "2"]),
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          extensions: string_list(&["5", "...", "6"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    }
  }

  fn first_case_9() -> Resolve {
    Resolve {
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          extensions: string_list(&["5"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    }
  }

  fn first_case_10() -> Resolve {
    Resolve {
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          extensions: string_list(&["5", "...", "6"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    }
  }

  #[test]
  fn test_merge_resolver_options_0() {
    let base = Resolve {
      extensions: string_list(&["a", "b"]),
      alias: Some(vec![("c".to_string(), vec![AliasMap::Ignore])].into()),
      symlinks: Some(false),
      main_files: string_list(&["d", "e", "f"]),
      main_fields: string_list(&["g", "h", "i"]),
      condition_names: string_list(&["j", "k"]),
      ..Default::default()
    };
    let another = Resolve {
      extensions: string_list(&["a1", "b1"]),
      alias: Some(vec![("c2".to_string(), vec![AliasMap::Ignore])].into()),
      prefer_relative: Some(true),
      main_files: string_list(&["d1", "e", "..."]),
      main_fields: string_list(&["...", "h", "..."]),
      condition_names: string_list(&["f", "..."]),
      ..Default::default()
    };
    let options = merge_resolve(base, another);
    assert_eq!(options.extensions.expect("should be Ok"), vec!["a1", "b1"]);
    assert!(options.prefer_relative.expect("should be Ok"));
    assert!(!options.symlinks.expect("should be Ok"));
    assert_eq!(
      options.main_files.expect("should be Ok"),
      vec!["d1", "e", "d", "e", "f"]
    );
    assert_eq!(
      options.main_fields.expect("should be Ok"),
      vec!["g", "h", "i", "h", "g", "h", "i"]
    );
    assert_eq!(
      options.alias.expect("should be Ok"),
      vec![
        ("c".to_string(), vec![AliasMap::Ignore]),
        ("c2".to_string(), vec![AliasMap::Ignore])
      ]
      .into()
    );
    assert_eq!(options.condition_names.expect("should be Ok").len(), 3);
  }

  #[test]
  fn test_merge_resolver_options_1() {
    let first = Resolve {
      extensions: string_list(&["1"]),
      ..Default::default()
    };
    let second = Resolve {
      modules: string_list(&["2"]),
      ..Default::default()
    };
    pretty_assertions::assert_eq!(
      merge_resolve(first, second),
      Resolve {
        extensions: string_list(&["1"]),
        modules: string_list(&["2"]),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_2() {
    let first = Resolve {
      extensions: string_list(&["1"]),
      ..Default::default()
    };
    let second = Resolve {
      extensions: string_list(&["2"]),
      ..Default::default()
    };
    pretty_assertions::assert_eq!(
      merge_resolve(first, second),
      Resolve {
        extensions: string_list(&["2"]),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_3() {
    let first = Resolve {
      extensions: string_list(&["1"]),
      modules: string_list(&["1"]),
      alias: Some(vec![].into()),
      ..Default::default()
    };
    let second = Resolve {
      extensions: string_list(&["2"]),
      modules: string_list(&["2", "...", "3"]),
      alias: Some(vec![("2".to_string(), vec![AliasMap::Ignore])].into()),
      ..Default::default()
    };
    pretty_assertions::assert_eq!(
      merge_resolve(first, second),
      Resolve {
        extensions: string_list(&["2"]),
        modules: string_list(&["2", "1", "3"]),
        alias: Some(vec![("2".to_string(), vec![AliasMap::Ignore])].into()),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_4() {
    let first = Resolve {
      extensions: string_list(&["1"]),
      modules: string_list(&["1"]),
      main_fields: string_list(&["1"]),
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          modules: string_list(&["5"]),
          main_fields: string_list(&["5", "...", "6"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    };
    let second = Resolve {
      extensions: string_list(&["8"]),
      modules: string_list(&["8"]),
      main_fields: string_list(&["8"]),
      ..Default::default()
    };
    pretty_assertions::assert_eq!(
      merge_resolve(first, second),
      Resolve {
        extensions: string_list(&["8"]),
        modules: string_list(&["8"]),
        main_fields: string_list(&["8"]),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_5() {
    let first = Resolve {
      extensions: string_list(&["1"]),
      modules: string_list(&["1"]),
      main_fields: string_list(&["1"]),
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          modules: string_list(&["5"]),
          main_fields: string_list(&["5", "...", "6"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    };
    let second = Resolve {
      extensions: string_list(&["8", "..."]),
      modules: string_list(&["8", "..."]),
      main_fields: string_list(&["8", "..."]),
      condition_names: string_list(&["8", "..."]),
      ..Default::default()
    };
    pretty_assertions::assert_eq!(
      merge_resolve(first, second),
      Resolve {
        extensions: string_list(&["8", "1"]),
        modules: string_list(&["8", "1"]),
        main_fields: string_list(&["1"]),
        condition_names: string_list(&["8", "..."]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              modules: string_list(&["8", "5"]),
              main_fields: string_list(&["8", "5", "...", "6"]),
              ..Default::default()
            }
          ),
          (
            "default".into(),
            Resolve {
              main_fields: string_list(&["8", "..."]),
              ..Default::default()
            }
          )
        ])),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_6() {
    let second = Resolve {
      extensions: string_list(&["8", "..."]),
      ..Default::default()
    };
    pretty_assertions::assert_eq!(
      merge_resolve(first_case_5(), second),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["8", "5", "...", "6"]),
              ..Default::default()
            }
          ),
          (
            "default".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            }
          )
        ])),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_7() {
    let second = Resolve {
      extensions: string_list(&["8", "..."]),
      ..Default::default()
    };
    pretty_assertions::assert_eq!(
      merge_resolve(first_case_6(), second),
      Resolve {
        extensions: string_list(&["8", "1", "...", "2"]),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_8() {
    let second = Resolve {
      extensions: string_list(&["8", "..."]),
      ..Default::default()
    };
    pretty_assertions::assert_eq!(
      merge_resolve(first_case_7(), second),
      Resolve {
        extensions: string_list(&["8", "1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8", "5"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_9() {
    let second = Resolve {
      extensions: string_list(&["8", "..."]),
      ..Default::default()
    };
    pretty_assertions::assert_eq!(
      merge_resolve(first_case_8(), second),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["8", "5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "default".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_10() {
    pretty_assertions::assert_eq!(
      merge_resolve(first_case_9(), Resolve::default()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["5"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_11() {
    pretty_assertions::assert_eq!(
      merge_resolve(first_case_10(), Resolve::default()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["5", "...", "6"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_12() {
    let second = || Resolve {
      by_dependency: Some(ByDependency::from_iter([(
        "y".into(),
        Resolve {
          extensions: string_list(&["8"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    };

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_1(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([(
          "y".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_2(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8"]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_3(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8"]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_4(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8"]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_5(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8"]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_6(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([(
          "y".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_7(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8"]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_8(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8"]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_9(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8"]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_10(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8"]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );
  }

  #[test]
  fn test_merge_resolver_options_13() {
    let second = || Resolve {
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          extensions: string_list(&["8"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    };

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_1(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_2(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        ),])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_3(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_4(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_5(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_6(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_7(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_8(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_9(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_10(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );
  }

  #[test]
  fn test_merge_resolver_options_14() {
    let second = || Resolve {
      by_dependency: Some(ByDependency::from_iter([(
        "y".into(),
        Resolve {
          extensions: string_list(&["8", "..."]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    };

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_1(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([(
          "y".into(),
          Resolve {
            extensions: string_list(&["8", "..."]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_2(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_3(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_4(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_5(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_6(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([(
          "y".into(),
          Resolve {
            extensions: string_list(&["8", "..."]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_7(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_8(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_9(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_10(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );
  }

  #[test]
  fn test_merge_resolver_options_15() {
    let second = || Resolve {
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          extensions: string_list(&["8", "..."]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    };

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_1(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8", "..."]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_2(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8", "5"]),
            ..Default::default()
          },
        ),])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_3(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8", "5", "...", "6"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_4(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8", "5"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_5(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8", "5", "...", "6"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_6(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8", "..."]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_7(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8", "5"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_8(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["8", "5", "...", "6"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_9(), Resolve::default()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["5"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_10(), Resolve::default()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["5", "...", "6"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      }
    );
  }

  #[test]
  fn test_merge_resolver_options_16() {
    let second = || Resolve {
      extensions: string_list(&["7", "..."]),
      by_dependency: Some(ByDependency::from_iter([
        (
          "x".into(),
          Resolve {
            extensions: string_list(&["8", "..."]),
            ..Default::default()
          },
        ),
        (
          "y".into(),
          Resolve {
            extensions: string_list(&["9", "..."]),
            ..Default::default()
          },
        ),
      ])),
      ..Default::default()
    };

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_1(), second()),
      Resolve {
        extensions: string_list(&["7", "1"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["9", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_2(), second()),
      Resolve {
        extensions: string_list(&["7", "1"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["8", "7", "5"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["9", "..."]),
              ..Default::default()
            },
          ),
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_3(), second()),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "default".into(),
            Resolve {
              extensions: string_list(&["7", "..."]),
              ..Default::default()
            },
          ),
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["8", "7", "5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["9", "7", "..."]),
              ..Default::default()
            },
          ),
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_4(), second()),
      Resolve {
        extensions: string_list(&["7", "..."]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["8", "7", "5"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["9", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_5(), second()),
      Resolve {
        by_dependency: Some(ByDependency::from_iter([
          (
            "default".into(),
            Resolve {
              extensions: string_list(&["7", "..."]),
              ..Default::default()
            },
          ),
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["8", "7", "5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["9", "7", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_6(), second()),
      Resolve {
        extensions: string_list(&["7", "1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["8", "..."]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["9", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_7(), second()),
      Resolve {
        extensions: string_list(&["7", "1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["8", "7", "5"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["9", "..."]),
              ..Default::default()
            },
          )
        ])),
        ..Default::default()
      }
    );

    pretty_assertions::assert_eq!(
      merge_resolve(first_case_8(), second()),
      Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "default".into(),
            Resolve {
              extensions: string_list(&["7", "..."]),
              ..Default::default()
            },
          ),
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["8", "7", "5", "...", "6"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["9", "7", "..."]),
              ..Default::default()
            },
          ),
        ])),
        ..Default::default()
      }
    );
  }

  #[test]
  fn test_merge_resolver_options_17() {
    let second = || Resolve {
      extensions: string_list(&["8", "...", "9"]),
      ..Default::default()
    };
    {
      let first = Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["3", "...", "4"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["5"]),
              ..Default::default()
            },
          ),
          (
            "default".into(),
            Resolve {
              extensions: string_list(&["6", "...", "7"]),
              ..Default::default()
            },
          ),
        ])),
        ..Default::default()
      };

      pretty_assertions::assert_eq!(
        merge_resolve(first, second()),
        Resolve {
          extensions: string_list(&["1", "...", "2"]),
          by_dependency: Some(ByDependency::from_iter([
            (
              "x".into(),
              Resolve {
                extensions: string_list(&["8", "3", "...", "4", "9"]),
                ..Default::default()
              },
            ),
            (
              "y".into(),
              Resolve {
                extensions: string_list(&["8", "5", "9"]),
                ..Default::default()
              },
            ),
            (
              "default".into(),
              Resolve {
                extensions: string_list(&["8", "6", "...", "7", "9"]),
                ..Default::default()
              },
            ),
          ])),
          ..Default::default()
        }
      );
    }

    {
      let first = Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              extensions: string_list(&["3", "...", "4"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              extensions: string_list(&["5"]),
              ..Default::default()
            },
          ),
        ])),
        ..Default::default()
      };

      pretty_assertions::assert_eq!(
        merge_resolve(first, second()),
        Resolve {
          extensions: string_list(&["1", "...", "2"]),
          by_dependency: Some(ByDependency::from_iter([
            (
              "x".into(),
              Resolve {
                extensions: string_list(&["8", "3", "...", "4", "9"]),
                ..Default::default()
              },
            ),
            (
              "y".into(),
              Resolve {
                extensions: string_list(&["8", "5", "9"]),
                ..Default::default()
              },
            ),
            (
              "default".into(),
              Resolve {
                extensions: string_list(&["8", "...", "9"]),
                ..Default::default()
              },
            ),
          ])),
          ..Default::default()
        }
      );
    }

    {
      let first = Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([(
          "default".into(),
          Resolve {
            extensions: string_list(&["6", "...", "7"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      };

      pretty_assertions::assert_eq!(
        merge_resolve(first, second()),
        Resolve {
          extensions: string_list(&["1", "...", "2"]),
          by_dependency: Some(ByDependency::from_iter([(
            "default".into(),
            Resolve {
              extensions: string_list(&["8", "6", "...", "7", "9"]),
              ..Default::default()
            },
          ),])),
          ..Default::default()
        }
      );
    }

    {
      let first = Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([
          ("x".into(), Resolve::default()),
          ("y".into(), Resolve::default()),
          (
            "default".into(),
            Resolve {
              extensions: string_list(&["6", "...", "7"]),
              ..Default::default()
            },
          ),
        ])),
        ..Default::default()
      };

      pretty_assertions::assert_eq!(
        merge_resolve(first, second()),
        Resolve {
          extensions: string_list(&["1", "...", "2"]),
          by_dependency: Some(ByDependency::from_iter([
            (
              "default".into(),
              Resolve {
                extensions: string_list(&["8", "6", "...", "7", "9"]),
                ..Default::default()
              },
            ),
            (
              "x".into(),
              Resolve {
                extensions: string_list(&["8", "...", "9"]),
                ..Default::default()
              },
            ),
            (
              "y".into(),
              Resolve {
                extensions: string_list(&["8", "...", "9"]),
                ..Default::default()
              },
            ),
          ])),
          ..Default::default()
        }
      );
    }

    {
      let first = Resolve {
        extensions: string_list(&["1", "...", "2"]),
        by_dependency: Some(ByDependency::from_iter([(
          "x".into(),
          Resolve {
            extensions: string_list(&["3", "...", "4"]),
            ..Default::default()
          },
        )])),
        ..Default::default()
      };

      pretty_assertions::assert_eq!(
        merge_resolve(first, second()),
        Resolve {
          extensions: string_list(&["1", "...", "2"]),
          by_dependency: Some(ByDependency::from_iter([
            (
              "x".into(),
              Resolve {
                extensions: string_list(&["8", "3", "...", "4", "9"]),
                ..Default::default()
              },
            ),
            (
              "default".into(),
              Resolve {
                extensions: string_list(&["8", "...", "9"]),
                ..Default::default()
              },
            ),
          ])),
          ..Default::default()
        }
      );
    }
  }

  #[test]
  fn test_merge_resolver_options_18() {
    let first = Resolve {
      extensions: string_list(&["1"]),
      by_dependency: Some(ByDependency::from_iter([
        (
          "x".into(),
          Resolve {
            modules: string_list(&["2"]),
            ..Default::default()
          },
        ),
        (
          "default".into(),
          Resolve {
            main_fields: string_list(&["3"]),
            ..Default::default()
          },
        ),
      ])),
      ..Default::default()
    };

    let second = Resolve {
      by_dependency: Some(ByDependency::from_iter([(
        "y".into(),
        Resolve {
          main_files: string_list(&["4"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    };

    pretty_assertions::assert_eq!(
      merge_resolve(first, second),
      Resolve {
        extensions: string_list(&["1"]),
        by_dependency: Some(ByDependency::from_iter([
          (
            "x".into(),
            Resolve {
              modules: string_list(&["2"]),
              ..Default::default()
            },
          ),
          (
            "default".into(),
            Resolve {
              main_fields: string_list(&["3"]),
              ..Default::default()
            },
          ),
          (
            "y".into(),
            Resolve {
              main_fields: string_list(&["3"]),
              main_files: string_list(&["4"]),
              ..Default::default()
            },
          ),
        ])),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_19() {
    let first = Resolve {
      extensions: string_list(&[]),
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          extensions: string_list(&["1", "2", "3"]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    };

    let second = Resolve {
      extensions: string_list(&[]),
      ..Default::default()
    };

    pretty_assertions::assert_eq!(
      merge_resolve(first, second),
      Resolve {
        extensions: string_list(&[]),
        ..Default::default()
      }
    )
  }

  #[test]
  fn test_merge_resolver_options_20() {
    let first = Resolve {
      alias: Some(vec![].into()),
      fallback: Some(vec![].into()),
      extension_alias: Some(vec![]),
      by_dependency: Some(ByDependency::from_iter([(
        "x".into(),
        Resolve {
          alias: Some(vec![].into()),
          fallback: Some(vec![].into()),
          extension_alias: Some(vec![]),
          ..Default::default()
        },
      )])),
      ..Default::default()
    };

    let second = Resolve {
      alias: Some(vec![("fakemodule".to_string(), vec!["realmodule".into()])].into()),
      fallback: Some(
        vec![(
          "fallbackmodule".to_string(),
          vec!["fallbacktomodule".into()],
        )]
        .into(),
      ),
      extension_alias: Some(vec![(".js".to_string(), vec![".ts".to_string()])]),
      ..Default::default()
    };

    pretty_assertions::assert_eq!(
      merge_resolve(first, second),
      Resolve {
        alias: Some(vec![("fakemodule".to_string(), vec!["realmodule".into()])].into()),
        fallback: Some(
          vec![(
            "fallbackmodule".to_string(),
            vec!["fallbacktomodule".into()],
          )]
          .into(),
        ),
        extension_alias: Some(vec![(".js".to_string(), vec![".ts".to_string()])]),
        ..Default::default()
      }
    )
  }

  #[test]
  fn merge_resolver_options_false_alias() {
    let first = Resolve {
      alias: Some(vec![("2".to_string(), vec![AliasMap::Ignore])].into()),
      ..Default::default()
    };
    let second = Resolve {
      alias: Some(Alias::OverwriteToNoAlias),
      ..Default::default()
    };
    pretty_assertions::assert_eq!(
      merge_resolve(first, second),
      Resolve {
        alias: Some(Alias::OverwriteToNoAlias),
        ..Default::default()
      }
    )
  }
}
