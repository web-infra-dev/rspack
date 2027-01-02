use std::sync::Arc;

use rspack_loader_runner::{
  Loader, LoaderCacheMetadata, LoaderExecutionKind, LoaderFilter, LoaderMetadata,
  LoaderMetadataList, LoaderRequest, create_loader_items,
};

struct TestLoader(LoaderRequest, LoaderExecutionKind);

impl Loader for TestLoader {
  fn request(&self) -> &LoaderRequest {
    &self.0
  }

  fn execution_kind(&self) -> LoaderExecutionKind {
    self.1
  }
}

#[test]
fn test_replace_loader_keeps_rule_metadata_and_resets_execution() {
  let native = TestLoader(
    LoaderRequest::builtin("builtin:test"),
    LoaderExecutionKind::Native,
  );
  let metadata: LoaderMetadataList = Box::new([Some(Arc::new(LoaderMetadata {
    cache: Some(LoaderCacheMetadata::default()),
    filter: Some(LoaderFilter::new(None)),
    parallel: true,
    ..Default::default()
  }))]);
  let mut items = create_loader_items(&[Arc::new(native)], Some(&metadata));
  let item = &mut items[0];
  item.set_data(serde_json::json!({ "pitched": true }));
  item.set_pitch_executed();
  item.set_normal_executed();
  item.set_filter_matched();
  item.set_finish_called();

  let js: Arc<dyn Loader> = Arc::new(TestLoader(
    LoaderRequest::File {
      path: "/loader.js".into(),
      query: None,
    },
    LoaderExecutionKind::JavaScript { parallel: false },
  ));
  item.replace_loader(js);

  assert!(item.parallel());
  assert!(Arc::ptr_eq(
    item.metadata().unwrap(),
    metadata[0].as_ref().unwrap()
  ));
  assert_eq!(item.request().specifier(), "/loader.js");
  assert_eq!(
    item.execution_kind(),
    LoaderExecutionKind::JavaScript {
      parallel: !cfg!(target_family = "wasm"),
    }
  );
  assert!(item.data().is_null());
  assert!(!item.pitch_executed());
  assert!(!item.normal_executed());
  assert!(!item.filter_matched());
  assert!(!item.finish_called());
}
