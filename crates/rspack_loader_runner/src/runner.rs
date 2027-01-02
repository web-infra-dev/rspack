use std::{fmt::Debug, sync::Arc};

use rspack_error::{Diagnostic, Error, Result, error};
use rspack_fs::ReadableFileSystem;
use rspack_paths::Utf8PathBuf;
use rspack_sources::SourceMap;
use tracing::{Instrument, info_span};

use crate::{
  LoaderMetadataList, ParseMeta, ResourceKind,
  content::{AdditionalData, Content, ResourceData},
  context::{LoaderContext, LoaderDependencies, State},
  loader::{Loader, LoaderItem},
  plugin::LoaderRunnerPlugin,
};

impl<Context: Send> LoaderContext<Context> {
  async fn start_yielding(&mut self) -> Result<bool> {
    if self.current_loader().execution_kind().is_javascript()
      && let Some(plugin) = &self.plugin
    {
      plugin.clone().start_yielding(self).await?;
      return Ok(true);
    }
    Ok(false)
  }
}

async fn run_pitch_chain<Context: Send>(cx: &mut LoaderContext<Context>) -> Result<()> {
  let chain = cx
    .current_chain()
    .expect("pitching requires a current loader chain");
  let chain_end = chain.end as i32;
  let span = info_span!(
    "run_loader_chain:pitch",
    resource = cx.resource(),
    chain_len = chain.len(),
    chain_start = chain.start,
    chain_end = chain.end,
    execution_kind = ?cx.current_loader().execution_kind(),
  );

  async {
    while cx.loader_index < chain_end {
      let yield_span = info_span!("run_loader:pitch:yield_to_js", resource = cx.resource());
      if cx.start_yielding().instrument(yield_span).await? {
        if cx.content.is_some() {
          break;
        }
        continue;
      }

      if cx.current_loader().pitch_executed() {
        cx.loader_index += 1;
        continue;
      }

      cx.current_loader().set_pitch_executed();
      let loader = cx.current_loader().loader().clone();
      let loader_span = info_span!("run_loader:pitch", resource = cx.resource());
      cx.reset_dependency_changes();
      let result = loader.pitch(cx).instrument(loader_span).await;
      cx.merge_dependency_changes();
      result?;
      if cx.content.is_some() {
        break;
      }
    }
    Ok::<(), Error>(())
  }
  .instrument(span)
  .await
}

impl<Context: Send> LoaderContext<Context> {
  /// Execute the current root chain's normal loaders without consulting the loader cache.
  pub async fn run_normal_chain(&mut self) -> Result<()> {
    let cx = self;
    let chain = cx
      .current_root_chain()
      .expect("normal execution requires a current root chain");
    let chain_start = chain.start as i32;
    let span = info_span!(
      "run_loader_chain:normal",
      resource = cx.resource(),
      chain_len = chain.len(),
      chain_start = chain.start,
      chain_end = chain.end,
      is_cache = cx.current_loader().cache(),
    );

    async {
      while cx.loader_index >= chain_start {
        if cx.current_loader().normal_executed() {
          cx.loader_index -= 1;
          continue;
        }

        if cx.current_loader().should_skip_normal(cx.content.as_ref()) {
          cx.current_loader().set_normal_executed();
          cx.loader_index -= 1;
          continue;
        }

        let yield_span = info_span!("run_loader:yield_to_js", resource = cx.resource());
        if cx.start_yielding().instrument(yield_span).await? {
          continue;
        }

        if cx.current_loader().normal_executed() {
          cx.loader_index -= 1;
          continue;
        }

        cx.current_loader().set_normal_executed();
        let loader = cx.current_loader().loader().clone();
        let loader_span = info_span!("run_loader:normal", resource = cx.resource());
        let result = loader.run(cx).instrument(loader_span).await;
        if result.is_ok() && !cx.current_loader().finish_called() {
          // If nothing is returned from this loader, set every output to None
          // to match webpack loader-runner behavior.
          cx.finish_with_empty();
        }
        cx.merge_dependency_changes();
        result?;
      }
      Ok::<(), Error>(())
    }
    .instrument(span)
    .await
  }
}

#[tracing::instrument("LoaderRunner:process_resource",
  skip_all,
  fields(resource = loader_context.resource_data.resource())
)]
async fn process_resource<Context: Send>(
  loader_context: &mut LoaderContext<Context>,
  fs: Arc<dyn ReadableFileSystem>,
) -> Result<()> {
  if let Some(plugin) = &loader_context.plugin
    && let Some((content, source_map)) = plugin
      .process_resource(
        &loader_context.resource_data,
        &mut loader_context.diagnostics,
        &mut loader_context.added_dependencies,
        fs,
      )
      .await?
  {
    loader_context.content = Some(content);
    loader_context.source_map = source_map.map(Box::new);
    loader_context.merge_dependency_changes();
    return Ok(());
  }

  let resource_data = &loader_context.resource_data;
  let scheme = resource_data.get_scheme();
  if scheme.is_none() {
    return Ok(());
  }

  let resource = resource_data.resource();
  Err(error!(
    r#"Reading from "{resource}" is not handled by plugins (Unhandled scheme).
Rspack supports "data:" and "file:" URIs by default.
You may need an additional plugin to handle "{scheme}:" URIs."#
  ))
}

fn create_loader_context<Context: Send>(
  loader_items: Vec<LoaderItem<Context>>,
  resource_data: Arc<ResourceData>,
  plugin: Option<Arc<dyn LoaderRunnerPlugin<Context = Context>>>,
  context: Context,
) -> LoaderContext<Context> {
  let mut dependencies = LoaderDependencies::default();
  if resource_data.get_scheme().is_none()
    && let Some(resource_path) = resource_data.path()
    && resource_path.is_absolute()
  {
    dependencies.file.insert(match resource_data.kind() {
      ResourceKind::File(file) => file.path().clone(),
      _ => resource_path.into(),
    });
  }

  LoaderContext {
    hot: false,
    cacheable: true,
    parse_meta: Default::default(),
    dependencies,
    added_dependencies: Default::default(),
    removed_dependencies: Default::default(),
    content: None,
    context,
    source_map: None,
    additional_data: None,
    state: State::Init,
    loader_index: 0,
    loader_items,
    plugin,
    resource_data,
    diagnostics: vec![],
  }
}

pub fn create_loader_items<C: Send>(
  loaders: &[Arc<dyn Loader<C>>],
  loader_metadata: Option<&LoaderMetadataList>,
) -> Vec<LoaderItem<C>> {
  if let Some(metadata) = loader_metadata {
    assert_eq!(
      loaders.len(),
      metadata.len(),
      "loader metadata must stay aligned with loaders"
    );
  }
  loaders
    .iter()
    .enumerate()
    .map(|(i, loader)| {
      LoaderItem::new(
        loader.clone(),
        loader_metadata.and_then(|metadata| metadata[i].clone()),
      )
    })
    .collect()
}

#[tracing::instrument("LoaderRunner:run_loaders", skip_all, level = "trace")]
pub async fn run_loaders<Context: Send>(
  loaders: Vec<LoaderItem<Context>>,
  resource_data: Arc<ResourceData>,
  plugin: Option<Arc<dyn LoaderRunnerPlugin<Context = Context>>>,
  context: Context,
  fs: Arc<dyn ReadableFileSystem>,
) -> (LoaderResult<Context>, Option<Error>) {
  let mut cx = create_loader_context(loaders, resource_data, plugin, context);
  let result = run_loaders_impl(&mut cx, fs).await;
  (LoaderResult::new(cx), result.err())
}

async fn run_loaders_impl<Context: Send>(
  cx: &mut LoaderContext<Context>,
  fs: Arc<dyn ReadableFileSystem>,
) -> Result<()> {
  if let Some(plugin) = cx.plugin.clone() {
    plugin.before_all(cx)?;
  }
  loop {
    match cx.state {
      State::Init => {
        cx.state.transition(State::Pitching);
      }
      State::Pitching => {
        if cx.loader_index >= cx.loader_items.len() as i32 {
          cx.state.transition(State::ProcessResource);
          continue;
        }
        run_pitch_chain(cx).await?;
        if cx.content.is_some() {
          cx.state.transition(State::Normal);
          cx.loader_index -= 1;
        }
      }
      State::ProcessResource => {
        let span = info_span!("run_loader:process_resource", resource = cx.resource());
        process_resource(cx, fs.clone()).instrument(span).await?;
        cx.loader_index = cx.loader_items.len() as i32 - 1;
        cx.state.transition(State::Normal);
      }
      State::Normal => {
        if cx.loader_index < 0 {
          cx.state.transition(State::Finished);
          continue;
        }

        cx.reset_dependency_changes();
        if let Some(plugin) = cx.plugin.clone() {
          plugin.run_normal_chain(cx).await?;
        } else {
          cx.run_normal_chain().await?;
        }
        cx.reset_dependency_changes();
      }
      State::Finished => break,
    }
  }

  if cx.content.is_none() {
    if let Some(loader) = cx.loader_items.first() {
      return Err(error!(
        "Final loader({loader}) didn't return a Buffer or String"
      ));
    }
    return Err(error!(
      "Final loader (unknown) didn't return a Buffer or String"
    ));
  }

  Ok(())
}

#[derive(Debug)]
pub struct LoaderResult<Context> {
  pub context: Context,
  pub cacheable: bool,
  pub dependencies: LoaderDependencies,
  pub diagnostics: Vec<Diagnostic>,
  pub content: Content,
  pub source_map: Option<Box<SourceMap>>,
  pub additional_data: Option<AdditionalData>,
  pub parse_meta: ParseMeta,
  pub current_loader: Option<Utf8PathBuf>,
}

impl<Context: Send> LoaderResult<Context> {
  pub fn new(loader_context: LoaderContext<Context>) -> Self {
    LoaderResult {
      context: loader_context.context,
      cacheable: loader_context.cacheable,
      dependencies: loader_context.dependencies,
      diagnostics: loader_context.diagnostics,
      content: loader_context
        .content
        .unwrap_or(Content::String(String::new())),
      source_map: loader_context.source_map,
      additional_data: loader_context.additional_data,
      parse_meta: loader_context.parse_meta,
      current_loader: (loader_context.loader_index >= 0)
        .then(|| {
          loader_context
            .loader_items
            .get(loader_context.loader_index as usize)
        })
        .flatten()
        .map(|loader| loader.path().to_path_buf()),
    }
  }
}

#[cfg(test)]
mod test {
  use std::{
    cell::RefCell,
    sync::{Arc, LazyLock},
  };

  use rspack_error::{Diagnostic, Result};
  use rspack_fs::{NativeFileSystem, ReadableFileSystem};
  use rspack_sources::SourceMap;

  use super::{Loader, LoaderContext, ResourceData, create_loader_items, run_loaders};
  use crate::{
    AdditionalData, LoaderDependencies, LoaderRequest, content::Content, plugin::LoaderRunnerPlugin,
  };

  struct TestContentPlugin;

  #[async_trait::async_trait]
  impl LoaderRunnerPlugin for TestContentPlugin {
    type Context = ();

    fn name(&self) -> &'static str {
      "test-content"
    }

    async fn process_resource(
      &self,
      _resource_data: &ResourceData,
      _diagnostics: &mut Vec<Diagnostic>,
      _dependencies: &mut LoaderDependencies,
      _fs: Arc<dyn ReadableFileSystem>,
    ) -> Result<Option<(Content, Option<SourceMap>)>> {
      Ok(Some((Content::Buffer(vec![]), None)))
    }
  }

  #[tokio::test]
  async fn should_have_the_right_execution_order() {
    thread_local! {
      static IDENTS: RefCell<Vec<String>> = RefCell::default();
    }

    struct Pitching;

    #[async_trait::async_trait]
    impl Loader<()> for Pitching {
      fn request(&self) -> &LoaderRequest {
        static REQUEST: LazyLock<LoaderRequest> = LazyLock::new(|| LoaderRequest::File {
          path: "/rspack/pitching-loader1".into(),
          query: None,
        });
        &REQUEST
      }

      async fn pitch(&self, _loader_context: &mut LoaderContext<()>) -> Result<()> {
        IDENTS.with(|i| i.borrow_mut().push("pitch1".to_string()));
        Ok(())
      }
    }

    struct Pitching2;

    #[async_trait::async_trait]
    impl Loader<()> for Pitching2 {
      fn request(&self) -> &LoaderRequest {
        static REQUEST: LazyLock<LoaderRequest> = LazyLock::new(|| LoaderRequest::File {
          path: "/rspack/pitching-loader2".into(),
          query: None,
        });
        &REQUEST
      }

      async fn pitch(&self, _loader_context: &mut LoaderContext<()>) -> Result<()> {
        IDENTS.with(|i| i.borrow_mut().push("pitch2".to_string()));
        Ok(())
      }
    }

    struct Normal;

    #[async_trait::async_trait]
    impl Loader<()> for Normal {
      fn request(&self) -> &LoaderRequest {
        static REQUEST: LazyLock<LoaderRequest> = LazyLock::new(|| LoaderRequest::File {
          path: "/rspack/normal-loader1".into(),
          query: None,
        });
        &REQUEST
      }

      async fn run(&self, _loader_context: &mut LoaderContext<()>) -> Result<()> {
        IDENTS.with(|i| i.borrow_mut().push("normal1".to_string()));
        Ok(())
      }
    }

    struct Normal2;

    #[async_trait::async_trait]
    impl Loader<()> for Normal2 {
      fn request(&self) -> &LoaderRequest {
        static REQUEST: LazyLock<LoaderRequest> = LazyLock::new(|| LoaderRequest::File {
          path: "/rspack/normal-loader2".into(),
          query: None,
        });
        &REQUEST
      }

      async fn run(&self, _loader_context: &mut LoaderContext<()>) -> Result<()> {
        IDENTS.with(|i| i.borrow_mut().push("normal2".to_string()));
        Ok(())
      }
    }

    struct PitchNormalBase;

    #[async_trait::async_trait]
    impl Loader<()> for PitchNormalBase {
      fn request(&self) -> &LoaderRequest {
        static REQUEST: LazyLock<LoaderRequest> = LazyLock::new(|| LoaderRequest::File {
          path: "/rspack/pitch-normal-base-loader".into(),
          query: None,
        });
        &REQUEST
      }

      async fn run(&self, _loader_context: &mut LoaderContext<()>) -> Result<()> {
        IDENTS.with(|i| i.borrow_mut().push("pitch-normal-base-normal".to_string()));
        Ok(())
      }

      async fn pitch(&self, _loader_context: &mut LoaderContext<()>) -> Result<()> {
        IDENTS.with(|i| i.borrow_mut().push("pitch-normal-base-pitch".to_string()));
        Ok(())
      }
    }

    struct PitchNormal;

    #[async_trait::async_trait]
    impl Loader<()> for PitchNormal {
      fn request(&self) -> &LoaderRequest {
        static REQUEST: LazyLock<LoaderRequest> = LazyLock::new(|| LoaderRequest::File {
          path: "/rspack/pitch-normal-loader".into(),
          query: None,
        });
        &REQUEST
      }

      async fn run(&self, _loader_context: &mut LoaderContext<()>) -> Result<()> {
        IDENTS.with(|i| i.borrow_mut().push("pitch-normal-normal".to_string()));
        Ok(())
      }

      async fn pitch(&self, loader_context: &mut LoaderContext<()>) -> Result<()> {
        IDENTS.with(|i| i.borrow_mut().push("pitch-normal-pitch".to_string()));
        loader_context.content = Some(Content::Buffer(vec![]));
        Ok(())
      }
    }

    struct PitchNormal2;

    #[async_trait::async_trait]
    impl Loader<()> for PitchNormal2 {
      fn request(&self) -> &LoaderRequest {
        static REQUEST: LazyLock<LoaderRequest> = LazyLock::new(|| LoaderRequest::File {
          path: "/rspack/pitch-normal-2-loader".into(),
          query: None,
        });
        &REQUEST
      }

      async fn run(&self, _loader_context: &mut LoaderContext<()>) -> Result<()> {
        IDENTS.with(|i| i.borrow_mut().push("pitch-normal-normal-2".to_string()));
        Ok(())
      }

      async fn pitch(&self, loader_context: &mut LoaderContext<()>) -> Result<()> {
        IDENTS.with(|i| i.borrow_mut().push("pitch-normal-pitch-2".to_string()));
        loader_context.content = Some(Content::Buffer(vec![]));
        Ok(())
      }
    }

    let c1 = Arc::new(Normal) as Arc<dyn Loader<()>>;
    let c2 = Arc::new(Normal2) as Arc<dyn Loader<()>>;
    let p1 = Arc::new(Pitching) as Arc<dyn Loader<()>>;
    let p2 = Arc::new(Pitching2) as Arc<dyn Loader<()>>;

    let rs = Arc::new(ResourceData::parse(
      "/rspack/main.js?abc=123#efg".to_owned(),
    ));

    // Ignore error: Final loader didn't return a Buffer or String
    assert!(
      run_loaders(
        create_loader_items(&[p1, p2, c1, c2], None),
        rs.clone(),
        Some(Arc::new(TestContentPlugin)),
        (),
        Arc::new(NativeFileSystem::new(false))
      )
      .await
      .1
      .is_some()
    );
    IDENTS.with(|i| assert_eq!(*i.borrow(), &["pitch1", "pitch2", "normal2", "normal1"]));
    IDENTS.with(|i| i.borrow_mut().clear());

    let p1 = Arc::new(PitchNormalBase) as Arc<dyn Loader<()>>;
    let p2 = Arc::new(PitchNormal) as Arc<dyn Loader<()>>;
    let p3 = Arc::new(PitchNormal2) as Arc<dyn Loader<()>>;

    // Ignore error: Final loader didn't return a Buffer or String
    assert!(
      run_loaders(
        create_loader_items(&[p1, p2, p3], None),
        rs.clone(),
        Some(Arc::new(TestContentPlugin)),
        (),
        Arc::new(NativeFileSystem::new(false))
      )
      .await
      .1
      .is_some()
    );
    IDENTS.with(|i| {
      // should not execute p3, as p2 pitched successfully.
      assert!(!i.borrow().contains(&"pitch-normal-normal-2".to_string()));
      assert!(!i.borrow().contains(&"pitch-normal-pitch-2".to_string()));
      // should skip normal stage of p2.
      assert!(!i.borrow().contains(&"pitch-normal-normal".to_string()));
      // should still run the normal stage of pitch normal base.
      assert_eq!(i.borrow()[0], "pitch-normal-base-pitch".to_string());
      assert_eq!(i.borrow()[2], "pitch-normal-base-normal".to_string());
      // p2 pitched successfully.
      assert_eq!(i.borrow()[1], "pitch-normal-pitch".to_string());
    });
  }

  #[tokio::test]
  async fn should_able_to_consume_additional_data() {
    struct Normal;

    #[async_trait::async_trait]
    impl Loader<()> for Normal {
      fn request(&self) -> &LoaderRequest {
        static REQUEST: LazyLock<LoaderRequest> = LazyLock::new(|| LoaderRequest::File {
          path: "/rspack/normal-loader1".into(),
          query: None,
        });
        &REQUEST
      }

      async fn run(&self, loader_context: &mut LoaderContext<()>) -> Result<()> {
        let data = loader_context
          .additional_data
          .as_ref()
          .unwrap()
          .get::<&str>()
          .unwrap();
        assert_eq!(*data, "additional-data");
        loader_context.finish_with((String::new(), None, None));
        Ok(())
      }
    }

    struct Normal2;

    #[async_trait::async_trait]
    impl Loader<()> for Normal2 {
      fn request(&self) -> &LoaderRequest {
        static REQUEST: LazyLock<LoaderRequest> = LazyLock::new(|| LoaderRequest::File {
          path: "/rspack/normal-loader2".into(),
          query: None,
        });
        &REQUEST
      }

      async fn run(&self, loader_context: &mut LoaderContext<()>) -> Result<()> {
        let mut additional_data: AdditionalData = Default::default();
        additional_data.insert("additional-data");
        loader_context.finish_with((String::new(), None, Some(additional_data)));
        Ok(())
      }
    }

    let rs = Arc::new(ResourceData::parse(
      "/rspack/main.js?abc=123#efg".to_owned(),
    ));

    assert!(
      run_loaders(
        create_loader_items(
          &[Arc::new(Normal) as Arc<dyn Loader>, Arc::new(Normal2)],
          None
        ),
        rs,
        Some(Arc::new(TestContentPlugin)),
        (),
        Arc::new(NativeFileSystem::new(false)),
      )
      .await
      .1
      .is_none()
    );
  }

  #[tokio::test]
  async fn should_override_data_if_finish_with_is_not_called() {
    struct Normal;

    #[async_trait::async_trait]
    impl Loader<()> for Normal {
      fn request(&self) -> &LoaderRequest {
        static REQUEST: LazyLock<LoaderRequest> = LazyLock::new(|| LoaderRequest::File {
          path: "/rspack/normal-loader1".into(),
          query: None,
        });
        &REQUEST
      }

      async fn run(&self, loader_context: &mut LoaderContext<()>) -> Result<()> {
        assert!(loader_context.content.is_some());
        // Does not call `LoaderContext::finish_with`
        Ok(())
      }
    }

    let rs = Arc::new(ResourceData::parse(
      "/rspack/main.js?abc=123#efg".to_owned(),
    ));

    struct Normal2;

    #[async_trait::async_trait]
    impl Loader<()> for Normal2 {
      fn request(&self) -> &LoaderRequest {
        static REQUEST: LazyLock<LoaderRequest> = LazyLock::new(|| LoaderRequest::File {
          path: "/rspack/normal-loader2".into(),
          query: None,
        });
        &REQUEST
      }

      async fn run(&self, loader_context: &mut LoaderContext<()>) -> Result<()> {
        let (content, source_map, additional_data) = loader_context.take_all();
        assert!(content.is_none());
        assert!(source_map.is_none());
        assert!(additional_data.is_none());
        Ok(())
      }
    }

    // Ignore error: Final loader didn't return a Buffer or String
    assert!(
      run_loaders(
        create_loader_items(&[Arc::new(Normal2), Arc::new(Normal)], None),
        rs,
        Some(Arc::new(TestContentPlugin)),
        (),
        Arc::new(NativeFileSystem::new(false))
      )
      .await
      .1
      .is_some()
    );
  }
}
