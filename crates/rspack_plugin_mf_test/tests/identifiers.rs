use std::collections::HashSet;

use rspack_core::{Context, LibIdentOptions, Module, runtime_mode::RuntimeMode};
use rspack_plugin_mf::{
  ConsumeSharedModule, ConsumeVersion, EnhancedConsumeOptions, ProvideSharedModule, ProvideVersion,
  ShareScope,
};

fn consume_options(
  share_scope: ShareScope,
  share_key: &str,
  import_resolved: Option<&str>,
) -> EnhancedConsumeOptions {
  EnhancedConsumeOptions {
    request: None,
    issuer_layer: None,
    layer: None,
    import: None,
    import_resolved: import_resolved.map(str::to_string),
    share_key: share_key.to_string(),
    share_scope,
    required_version: None,
    package_name: None,
    strict_version: false,
    singleton: false,
    eager: false,
    tree_shaking_mode: None,
  }
}

#[test]
fn provider_identifiers_distinguish_runtime_behavior() {
  let options = [
    (false, None, None, None, None),
    (true, None, None, None, None),
    (false, Some(true), None, None, None),
    (false, Some(false), None, None, None),
    (false, None, Some(ConsumeVersion::False), None, None),
    (
      false,
      None,
      Some(ConsumeVersion::Version("^1.0.0".into())),
      None,
      None,
    ),
    (false, None, None, Some(true), None),
    (false, None, None, Some(false), None),
    (false, None, None, None, Some("runtime-infer".to_string())),
  ];
  let mut identifiers = HashSet::new();
  for (eager, singleton, required_version, strict_version, tree_shaking_mode) in options {
    let module = ProvideSharedModule::new_enhanced(
      ShareScope::Single("default".into()),
      "react".into(),
      ProvideVersion::Version("1.0.0".into()),
      "/shared.js".into(),
      eager,
      singleton,
      required_version,
      strict_version,
      None,
      tree_shaking_mode,
      RuntimeMode::Webpack,
    );
    assert!(
      identifiers.insert(module.identifier()),
      "provider behavior must not collapse"
    );
  }
}

fn identifiers(scope: ShareScope, key: &str, layer: Option<&str>) -> [String; 2] {
  let mut options = consume_options(scope.clone(), key, Some("/shared.js"));
  options.layer = layer.map(str::to_string);
  options.strict_version = true;
  let consume = ConsumeSharedModule::new_enhanced(Context::from(""), options, RuntimeMode::Webpack);
  let provide = ProvideSharedModule::new_enhanced(
    scope,
    key.to_string(),
    ProvideVersion::Version("1.0.0".to_string()),
    "/shared.js".to_string(),
    false,
    None,
    None,
    None,
    layer.map(str::to_string),
    None,
    RuntimeMode::Webpack,
  );
  [
    consume.identifier().to_string(),
    provide.identifier().to_string(),
  ]
}

#[test]
fn test_identifiers_preserve_webpack_prefixes() {
  let [consume, provide] = identifiers(ShareScope::Single("default".into()), "react", None);
  assert!(consume.starts_with(
    "consume shared module (default) react@* (strict) (fallback: /shared.js) [identity:"
  ));
  assert!(
    provide.starts_with("provide shared module (default) react@1.0.0 = /shared.js [identity:")
  );
  assert_eq!(consume.split(' ').nth(4), Some("react@*"));
  assert_eq!(provide.split(' ').nth(4), Some("react@1.0.0"));
  let [consume, provide] = identifiers(
    ShareScope::Single("default".into()),
    "react",
    Some("server"),
  );
  assert!(consume.starts_with("consume shared module (default) (server) react@* "));
  assert!(provide.starts_with("provide shared module (default) (server) react@1.0.0 = "));
}

#[test]
fn test_identifiers_distinguish_scope_and_layer_delimiters() {
  let cases = [
    (ShareScope::Single("a|b".into()), "pkg", None),
    (
      ShareScope::Multiple(vec!["a".into(), "b".into()]),
      "pkg",
      None,
    ),
    (
      ShareScope::Multiple(vec!["b".into(), "a".into()]),
      "pkg",
      None,
    ),
    (
      ShareScope::Multiple(vec!["a:".into(), "b".into()]),
      "pkg",
      None,
    ),
    (
      ShareScope::Multiple(vec!["a".into(), ":b".into()]),
      "pkg",
      None,
    ),
    (ShareScope::Single("default".into()), "c", Some("a) b")),
    (ShareScope::Single("default".into()), "b) c", Some("a")),
    (ShareScope::Single("default".into()), "(a) b) c", None),
    (ShareScope::Single("default".into()), "pkg", Some("")),
    (ShareScope::Single("default".into()), "pkg", None),
  ];
  let mut consumes = HashSet::new();
  let mut provides = HashSet::new();
  for (scope, key, layer) in cases {
    let [consume, provide] = identifiers(scope, key, layer);
    assert!(consumes.insert(consume));
    assert!(provides.insert(provide));
  }
}

#[test]
fn test_consume_identifier_distinguishes_strict_and_singleton() {
  let make = |strict_version: bool, singleton: bool| {
    let mut options = consume_options(
      ShareScope::Single("default".into()),
      "react",
      Some("/workspace/a/node_modules/react/index.js"),
    );
    options.import = Some("react".to_string());
    options.required_version = Some(ConsumeVersion::Version("^18.0.0".into()));
    options.strict_version = strict_version;
    options.singleton = singleton;
    ConsumeSharedModule::new_enhanced(Context::from("/workspace/a"), options, RuntimeMode::Webpack)
  };
  let strict = make(true, false);
  let singleton = make(false, true);
  assert_ne!(strict.identifier(), singleton.identifier());
  assert!(strict.identifier().as_str().contains(" (strict)"));
  assert!(!strict.identifier().as_str().contains(" (singleton)"));
  assert!(singleton.identifier().as_str().contains(" (singleton)"));
  assert!(!singleton.identifier().as_str().contains(" (strict)"));
}

#[test]
fn test_shared_relative_and_readable_identifiers_are_context_independent() {
  let make_pair = |root: &str| {
    let resolved = format!("{root}/shared-lib/index.js");
    let mut options = consume_options(
      ShareScope::Single("default".into()),
      "shared-lib",
      Some(&resolved),
    );
    options.import = Some(resolved.clone());
    options.required_version = Some(ConsumeVersion::Version("^1.0.0".into()));
    options.singleton = true;
    let consume =
      ConsumeSharedModule::new_enhanced(Context::from(root), options, RuntimeMode::Webpack);
    let provide = ProvideSharedModule::new_enhanced(
      ShareScope::Single("default".into()),
      "shared-lib".to_string(),
      ProvideVersion::Version("1.0.0".to_string()),
      resolved,
      false,
      Some(true),
      Some(ConsumeVersion::Version("^1.0.0".into())),
      None,
      None,
      None,
      RuntimeMode::Webpack,
    );
    (consume, provide)
  };

  let (consume_a, provide_a) = make_pair("/tmp/workspace-a");
  let (consume_b, provide_b) = make_pair("/tmp/workspace-b-longer");

  // Raw identifiers keep absolute paths & webpack/manifest-compatible prefixes.
  assert_ne!(consume_a.identifier(), consume_b.identifier());
  assert_ne!(provide_a.identifier(), provide_b.identifier());
  assert_eq!(
    consume_a.identifier().as_str().split(' ').nth(4),
    Some("shared-lib@^1.0.0")
  );
  assert_eq!(
    provide_a.identifier().as_str().split(' ').nth(4),
    Some("shared-lib@1.0.0")
  );

  // Context-relative identifiers, readable identifiers, and lib_ident are identical across checkouts.
  assert_eq!(
    consume_a.relative_identifier("/tmp/workspace-a"),
    consume_b.relative_identifier("/tmp/workspace-b-longer"),
  );
  assert_eq!(
    provide_a.relative_identifier("/tmp/workspace-a"),
    provide_b.relative_identifier("/tmp/workspace-b-longer"),
  );
  assert_eq!(
    consume_a.lib_ident(LibIdentOptions {
      context: "/tmp/workspace-a",
    }),
    consume_b.lib_ident(LibIdentOptions {
      context: "/tmp/workspace-b-longer",
    }),
  );
  assert_eq!(
    consume_a.readable_identifier(&Context::from("/tmp/workspace-a")),
    "consume shared module (default) shared-lib@^1.0.0 (singleton) (fallback: ./shared-lib/index.js)",
  );
  assert_eq!(
    provide_a.readable_identifier(&Context::from("/tmp/workspace-a")),
    "provide shared module (default) shared-lib@1.0.0 = ./shared-lib/index.js",
  );
}

#[test]
fn test_shared_identifiers_contextify_loader_requests_and_absolute_share_keys() {
  let make_pair = |root: &str| {
    let loader_request = format!("{root}/loader.js!{root}/shared.js");
    let share_key = format!("{root}/shared.js");
    let mut options = consume_options(
      ShareScope::Single("default".into()),
      &share_key,
      Some(&loader_request),
    );
    options.import = Some(loader_request.clone());
    let consume =
      ConsumeSharedModule::new_enhanced(Context::from(root), options, RuntimeMode::Webpack);
    let provide = ProvideSharedModule::new_enhanced(
      ShareScope::Single("default".into()),
      share_key,
      ProvideVersion::Version("1.0.0".to_string()),
      loader_request,
      false,
      None,
      None,
      None,
      None,
      None,
      RuntimeMode::Webpack,
    );
    (consume, provide)
  };

  let (consume_a, provide_a) = make_pair("/tmp/ws-a");
  let (consume_b, provide_b) = make_pair("/tmp/ws-b-extended");

  assert_eq!(
    consume_a.relative_identifier("/tmp/ws-a"),
    consume_b.relative_identifier("/tmp/ws-b-extended"),
  );
  assert_eq!(
    provide_a.relative_identifier("/tmp/ws-a"),
    provide_b.relative_identifier("/tmp/ws-b-extended"),
  );
  // Deterministic IDs append to a shared buffer; both forms must stay in sync.
  for module in [&consume_a as &dyn Module, &provide_a] {
    for context in ["/tmp/ws-a", ""] {
      let mut buffer = String::from("prefix ");
      module.push_relative_identifier(context, &mut buffer);
      assert_eq!(
        buffer,
        format!("prefix {}", module.relative_identifier(context))
      );
    }
  }
  assert_eq!(
    consume_a.lib_ident(LibIdentOptions {
      context: "/tmp/ws-a",
    }),
    consume_b.lib_ident(LibIdentOptions {
      context: "/tmp/ws-b-extended",
    }),
  );
  assert_eq!(
    provide_a.lib_ident(LibIdentOptions {
      context: "/tmp/ws-a",
    }),
    provide_b.lib_ident(LibIdentOptions {
      context: "/tmp/ws-b-extended",
    }),
  );
  assert!(
    consume_a
      .relative_identifier("/tmp/ws-a")
      .contains("(fallback: ./loader.js!./shared.js)")
  );
  assert!(
    provide_a
      .relative_identifier("/tmp/ws-a")
      .contains("./shared.js@1.0.0 = ./loader.js!./shared.js")
  );
}
