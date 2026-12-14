use camino::{Utf8Path, Utf8PathBuf};
use rspack_cacheable::{CacheableContext, from_bytes, to_bytes};
use rspack_core::{
  ContextElementDependency, ContextTypePrefix, Dependency, DependencyCategory, DependencyType,
  ModuleSpecifier, Request, RuleLoaders,
};

struct Root(Utf8PathBuf);

impl CacheableContext for Root {
  fn project_root(&self) -> Option<&Utf8Path> {
    Some(&self.0)
  }
}

#[test]
fn request_preserves_resolver_syntax() {
  for input in [
    "",
    ".",
    "../",
    "./a.js",
    "react",
    "@scope/pkg",
    "#internal/name#section",
    "/public/img.svg?raw#icon",
    "?query",
    "./file\0#name?x=\0#hash#frag",
    "./file\u{200b}#name?x=\u{200b}#hash#frag",
    "!!a!!b!!!!./c",
    "./虚拟.js!=!-!loader??ident!./a",
    "builtin:swc-loader??shared!./a.ts",
    "data:text/javascript,foo!bar",
    "https://host/a!b?x#c",
    "./virtual!=!data:text/javascript,foo!bar",
    r"\\?\C:\src\file.js?x#y",
    "file:///tmp/a%23b.js?raw#x",
    "file:/non-canonical/path",
    "!!loader!./dir/",
  ] {
    let request = Request::parse(input);
    assert_eq!(request.as_str(), input);
    assert_eq!(request.clone(), request);
  }

  let request = Request::parse("./a.css!=!-!css-loader??theme!./a.js?raw#part");
  assert_eq!(request.match_resource().unwrap().as_str(), "./a.css");
  assert_eq!(request.rule_loaders(), RuleLoaders::PostOnly);
  let loader = &request.inline_loaders()[0];
  assert_eq!(loader.specifier.as_str(), "css-loader");
  assert_eq!(loader.query.as_deref(), Some("??theme"));
  let resource = request.resource();
  assert_eq!(resource.specifier().unwrap().as_str(), "./a.js");
  assert_eq!(resource.query(), Some("?raw"));
  assert_eq!(resource.fragment(), Some("#part"));
  for input in [
    "/public/icon.svg",
    "!!/public/icon.svg",
    "css-loader!/public/icon.svg",
  ] {
    assert!(matches!(
      Request::parse(input).resource().specifier(),
      Some(ModuleSpecifier::RootRelative(_))
    ));
  }
}

#[test]
fn cached_requests_rebuild_only_filesystem_paths() {
  let (old, new) = if cfg!(windows) {
    (Root("C:\\checkout-a".into()), Root("D:\\checkout-b".into()))
  } else {
    (Root("/checkout-a".into()), Root("/checkout-b".into()))
  };
  let inline = |root: &Root| {
    format!(
      "{}!=!!!{}??shared!builtin:swc-loader!{}?original=/checkout-a#part",
      root.0.join("virtual.js"),
      root.0.join("loader.js"),
      root.0.join("index.js")
    )
  };
  let (old_uri, new_uri) = if cfg!(windows) {
    ("file:///C:/checkout-a/", "file:///D:/checkout-b/")
  } else {
    ("file:///checkout-a/", "file:///checkout-b/")
  };
  let suffix = "a%23b.js?root=/checkout-a#part";
  let input = inline(&old);
  let requests = [
    Request::parse(&input),
    Request::parse("/checkout-a/public.js?raw"),
    Request::parse("data:text/plain,/checkout-a!foo"),
    Request::parse(&format!("{old_uri}{suffix}")),
    Request::parse(old_uri),
  ];
  // Force the lazy strings before serializing to catch stale cached spellings.
  assert_eq!(requests[0].as_str(), input);
  assert_eq!(requests[3].as_str(), format!("{old_uri}{suffix}"));
  assert_eq!(requests[4].as_str(), old_uri);
  let bytes = to_bytes(&requests, &old).unwrap();
  let restored: [Request; 5] = from_bytes(&bytes, &new).unwrap();
  assert_eq!(restored[0].as_str(), inline(&new));
  assert_eq!(restored[1], requests[1]);
  assert_eq!(restored[2], requests[2]);
  assert_eq!(restored[3].as_str(), format!("{new_uri}{suffix}"));
  assert_eq!(restored[4].as_str(), new_uri);

  let dependency = ContextElementDependency {
    id: 1.into(),
    weak: false,
    request: requests[0].clone(),
    user_request: "./index.js".into(),
    category: DependencyCategory::Esm,
    context: old.0.join("src").into(),
    layer: None,
    referenced_specifiers: None,
    dependency_type: DependencyType::ContextElement(ContextTypePrefix::Normal),
    attributes: None,
  };
  let bytes = to_bytes(&dependency, &old).unwrap();
  let restored: ContextElementDependency = from_bytes(&bytes, &new).unwrap();
  assert_eq!(restored.user_request, "./index.js");
  assert_eq!(
    restored.resource_identifier().as_deref(),
    Some(format!("context{}|{}", new.0.join("src"), inline(&new)).as_str())
  );
}

#[test]
fn relocated_files_escape_the_restored_root_and_preserve_empty_suffixes() {
  use rspack_loader_runner::FileResource;

  let (old, new) = if cfg!(windows) {
    (Root("C:\\checkout".into()), Root("D:\\checkout#new".into()))
  } else {
    (Root("/checkout".into()), Root("/checkout#new".into()))
  };
  let file = FileResource::with_suffix(old.0.join("a.js"), Some(""), None);
  assert_eq!(file.as_str(), old.0.join("a.js").as_str());
  let bytes = to_bytes(&file, &old).unwrap();
  let restored: FileResource = from_bytes(&bytes, &new).unwrap();
  let new_path = new.0.join("a.js");
  assert_eq!(restored.path().as_path(), new_path.as_path());
  let escaped = new.0.with_file_name("checkout\u{200b}#new").join("a.js");
  assert_eq!(restored.as_str(), escaped.as_str());
  assert_eq!(restored.query(), Some(""));
  assert_eq!(restored.fragment(), None);
}
