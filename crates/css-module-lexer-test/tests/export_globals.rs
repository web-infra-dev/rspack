use crate::support::*;

fn collect_global_idents(input: &str, mode: Mode) -> Vec<&str> {
  let (dependencies, warnings) = collect_dependencies(input, mode);
  assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
  dependencies
    .iter()
    .filter_map(|dep| match dep {
      Dependency::GlobalClass { name, .. } | Dependency::GlobalId { name, .. } => Some(*name),
      _ => None,
    })
    .collect()
}

#[test]
fn emits_global_classes_and_ids_in_local_mode() {
  let input = indoc! {r#"
    :global(.overlay) { position: fixed; }
    :global(#modal) { z-index: 10; }
    .local :global .space-class #space-id :local(.inner) .after-local { color: red; }
    .parent { :global(.nested-global) { color: blue; } }
    :is(:global(.in-is)) { display: block; }
  "#};

  assert_eq!(
    collect_global_idents(input, Mode::Local),
    vec![
      ".overlay",
      "#modal",
      ".space-class",
      "#space-id",
      ".after-local",
      ".nested-global",
      ".in-is",
    ]
  );
}

#[test]
fn emits_unscoped_classes_and_ids_in_global_mode() {
  let input = indoc! {r#"
    .overlay { position: fixed; }
    #modal { z-index: 10; }
    :local(.button) { color: blue; }
    .parent { .child #child-id { color: green; } }
  "#};

  assert_eq!(
    collect_global_idents(input, Mode::Global),
    vec![".overlay", "#modal", ".parent", ".child", "#child-id"]
  );
}

#[test]
fn does_not_emit_in_plain_css_mode() {
  let input = ".overlay #modal :global(.x) { color: red; }";
  assert!(collect_global_idents(input, Mode::Css).is_empty());
}

#[test]
fn respects_icss_selector_symbol_and_attribute_selectors() {
  let input = indoc! {r##"
    @value alias: real-class;
    :global(.alias) { color: red; }
    div[class=".not-a-class"][href="#not-an-id"] :global(.real-global) { color: blue; }
  "##};

  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert!(
    dependencies
      .iter()
      .any(|dep| matches!(dep, Dependency::ICSSSelectorSymbol { name: "alias", .. }))
  );
  let globals: Vec<_> = dependencies
    .iter()
    .filter_map(|dep| match dep {
      Dependency::GlobalClass { name, .. } | Dependency::GlobalId { name, .. } => Some(*name),
      _ => None,
    })
    .collect();
  assert_eq!(globals, vec![".real-global"]);
}

#[test]
fn emits_global_classes_in_pure_mode_when_paired_with_local_or_ignored() {
  let input = indoc! {r#"
    .local :global(.paired-global) { color: red; }
    /* cssmodules-pure-ignore */
    :global(.ignored-global) { color: blue; }
  "#};

  assert_eq!(
    collect_global_idents(input, Mode::Pure),
    vec![".paired-global", ".ignored-global"]
  );
}
