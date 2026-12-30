use rspack_core::{ModuleType, Request, RuleLoaderMode};

#[test]
fn split_loader_request() {
  for (input, mode, loaders, resource) in [
    ("./index.js", RuleLoaderMode::All, &[][..], "./index.js"),
    ("a!b", RuleLoaderMode::All, &["a"], "b"),
    ("a!!b", RuleLoaderMode::All, &["a"], "b"),
    ("!!a!!a!!", RuleLoaderMode::None, &["a", "a"], ""),
  ] {
    let request = Request::parse(input);
    assert_eq!(request.rule_loader_mode(), mode);
    assert_eq!(
      request
        .inline_loaders()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>(),
      loaders
    );
    assert_eq!(request.resource().as_str(), resource);
    assert_eq!(request.as_str(), input);
  }
}

#[test]
fn match_resource_type() {
  for marker in ["webpack", "rspack"] {
    for (resource, ty) in [("foo", "type/javascript"), ("foo.css", "javascript/auto")] {
      let input = format!("{resource}.{marker}[{ty}]!=!./index.js");
      let request = Request::parse(&input);
      let matched = request.match_resource().expect("match resource");
      assert_eq!(matched.resource.as_str(), resource);
      assert_eq!(matched.module_type(), Some(ModuleType::from(ty)));
      assert_eq!(request.as_str(), input);
    }
  }
}
