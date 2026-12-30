use std::{
  fs,
  path::PathBuf,
  sync::{Arc, LazyLock, Mutex},
  time::SystemTime,
};

use anyhow::{Context, Result, bail};
use rspack_core::{RunnerContext, rspack_sources::SourceMap};
use rspack_error::{Diagnostic, Error, Label};
use rspack_javascript_compiler::JavaScriptCompiler;
use rspack_loader_runner::LoaderContext;
use rspack_paths::Utf8Path;
use swc_config::is_module::IsModule;
use swc_core::{
  base::config::{Config, Options as SwcOptions, PluginConfig, SourceMapsConfig},
  common::FileName,
  ecma::{
    loader::{
      TargetEnv,
      resolve::Resolve,
      resolvers::{lru::CachingResolver, node::NodeModulesResolver},
    },
    parser::Syntax,
  },
};
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{Lang, Severity, SourceType};
use swc_next_ecma_codegen::{Options as CodegenOptions, generate};
use swc_next_ecma_parser::{NoTokenParserConfig, Options as ParserOptions, Parser};
use swc_next_plugin_runtime::compose::{LinkedModule, Prepared};

use super::runtime::CompiledModule;
use crate::SWC_NEXT_LOADER_REQUEST;

static PROVIDER: LazyLock<Result<Prepared>> = LazyLock::new(Prepared::new);
static RESOLVER: LazyLock<CachingResolver<NodeModulesResolver>> = LazyLock::new(|| {
  CachingResolver::new(
    40,
    NodeModulesResolver::new(TargetEnv::Node, Default::default(), true),
  )
});

#[derive(Debug, PartialEq, Eq)]
struct PluginFile {
  path: PathBuf,
  revision: Option<(SystemTime, u64)>,
}

pub(super) struct PluginChain<'a> {
  configs: &'a [PluginConfig],
  pub bytes: Vec<Vec<u8>>,
}

impl PluginChain<'_> {
  pub(super) fn link(&self) -> Result<LinkedModule> {
    let provider = PROVIDER
      .as_ref()
      .map_err(|error| anyhow::anyhow!("{error:#}"))?;
    let mut plugins = Vec::with_capacity(self.bytes.len());
    for (bytes, PluginConfig(name, _)) in self.bytes.iter().zip(self.configs) {
      // SAFETY: Configured plugins are trusted build dependencies chosen by
      // the caller. The SWC Next SDK requires guests to preserve AST invariants.
      let plugin = unsafe { provider.compile(bytes) }
        .with_context(|| format!("loading SWC Next Wasm plugin {name}"))?;
      plugins.push(plugin);
    }
    provider.relink(&plugins)
  }
}

#[derive(Debug)]
struct LoadedPlugins {
  files: Vec<PluginFile>,
  module: CompiledModule,
}

#[derive(Debug, Default)]
pub(super) struct PluginLoader {
  loaded: Mutex<Option<Arc<LoadedPlugins>>>,
}

impl PluginLoader {
  fn load(
    &self,
    configs: &[PluginConfig],
    cache_root: Option<&str>,
    context: &mut LoaderContext<RunnerContext>,
  ) -> Result<Arc<LoadedPlugins>> {
    let project = FileName::Real(context.context.options().context.as_path().into());
    let files = configs
      .iter()
      .map(|PluginConfig(name, _)| {
        let resolved = RESOLVER
          .resolve(&FileName::Real(name.into()), name)
          .or_else(|_| RESOLVER.resolve(&project, name))
          .with_context(|| format!("resolving SWC Next Wasm plugin {name}"))?;
        let FileName::Real(path) = resolved.filename else {
          bail!("SWC Next Wasm plugin {name} must resolve to a file");
        };
        if let Some(dependency) = Utf8Path::from_path(&path) {
          context.add_file_dependency(dependency);
        }
        let revision = fs::metadata(&path)
          .ok()
          .and_then(|metadata| Some((metadata.modified().ok()?, metadata.len())));
        Ok(PluginFile { path, revision })
      })
      .collect::<Result<Vec<_>>>()?;

    let mut loaded = self.loaded.lock().expect("SWC Next plugin loader lock");
    if let Some(plugins) = loaded.as_ref()
      && plugins.files == files
      && files.iter().all(|file| file.revision.is_some())
    {
      return Ok(Arc::clone(plugins));
    }

    let mut bytes = Vec::with_capacity(configs.len());
    let mut options = Vec::with_capacity(configs.len());
    for (file, PluginConfig(name, config)) in files.iter().zip(configs) {
      bytes.push(
        fs::read(&file.path).with_context(|| format!("reading SWC Next Wasm plugin {name}"))?,
      );
      options.push(serde_json::to_string(config)?);
    }
    let plugins = Arc::new(LoadedPlugins {
      files,
      module: CompiledModule::new(PluginChain { configs, bytes }, options, cache_root)?,
    });
    *loaded = Some(Arc::clone(&plugins));
    Ok(plugins)
  }

  pub(super) fn transform(
    &self,
    context: &mut LoaderContext<RunnerContext>,
    options: &mut SwcOptions,
    filename: &FileName,
    source: String,
    upstream_map: Option<SourceMap>,
  ) -> rspack_error::Result<(String, Option<SourceMap>)> {
    let Some(configs) = options
      .config
      .jsc
      .experimental
      .plugins
      .take()
      .filter(|configs| !configs.is_empty())
    else {
      return Ok((source, upstream_map));
    };
    let plugins = self.load(
      &configs,
      options.config.jsc.experimental.cache_root.as_deref(),
      context,
    )?;
    let source_maps = context.context.source_map_kind.enabled()
      && !matches!(
        options.config.source_maps,
        Some(SourceMapsConfig::Bool(false))
      );
    let original_map = if source_maps {
      match upstream_map {
        Some(map) => Some(map),
        None => JavaScriptCompiler::read_input_source_map(
          filename,
          &source,
          options
            .config
            .input_source_map
            .as_ref()
            .unwrap_or(&Default::default()),
        )?,
      }
    } else {
      None
    };

    let allocator = Allocator::new();
    let parser = Parser::init(
      &allocator,
      &source,
      parser_options(options),
      NoTokenParserConfig,
    );
    let swc_next_ecma_parser::ParseReturn {
      mut ast,
      diagnostics,
      ..
    } = parser.parse();
    emit_diagnostics(context, &source, diagnostics, "SWC Next parse error")?;

    plugins.module.with_instance(|guest| {
      let mut handle = guest.import_ast(&ast, &options.filename)?;
      // The Next chain shares one guest AST. Each plugin sees the previous plugin's edits.
      for (index, PluginConfig(name, _)) in configs.iter().enumerate() {
        let diagnostics = guest
          .transform(index as u32, &mut handle)
          .with_context(|| format!("running SWC Next Wasm plugin {name}"))?;
        emit_diagnostics(context, &source, diagnostics, "SWC Next Wasm plugin")?;
      }
      guest.export_ast(&mut ast, &handle)?;
      Ok(())
    })?;

    let output = generate(
      &ast,
      CodegenOptions {
        source_map_path: source_maps.then(|| options.filename.clone()),
        ..Default::default()
      },
    );
    let map = output.map.map(|map| {
      let map = SourceMap::new(
        map.mappings.into(),
        map.sources.into_iter().map(Into::into).collect(),
        vec![
          options
            .config
            .inline_sources_content
            .into_bool()
            .then(|| source.clone().into()),
        ],
        map
          .names
          .into_iter()
          .map(|name| name.to_owned().into())
          .collect(),
      );
      match original_map {
        Some(original) => original.compose(map.decoded_mappings(), map.names().iter().cloned()),
        None => map,
      }
    });
    Ok((output.code, map))
  }
}

fn parser_options(options: &SwcOptions) -> ParserOptions {
  let path_lang = Lang::from_path(&options.filename);
  let mut config = Config::default();
  config.jsc.syntax = options.config.jsc.syntax;
  config.adjust(Utf8Path::new(&options.filename).as_std_path());
  let lang = match config.jsc.syntax {
    Some(Syntax::Typescript(syntax)) if syntax.tsx => Lang::Tsx,
    Some(Syntax::Typescript(syntax)) if syntax.dts => Lang::Dts,
    Some(Syntax::Typescript(syntax)) if syntax.disallow_ambiguous_jsx_like => {
      if path_lang == Lang::Cts {
        Lang::Cts
      } else {
        Lang::Mts
      }
    }
    Some(Syntax::Typescript(_)) => Lang::Ts,
    Some(syntax) if syntax.jsx() => Lang::Jsx,
    Some(_) => Lang::Js,
    None if path_lang.is_typescript() => path_lang,
    None => Lang::Js,
  };
  let source_type = match options.config.is_module.unwrap_or_default() {
    IsModule::Bool(true) => SourceType::Module,
    IsModule::Bool(false) => SourceType::Script,
    IsModule::CommonJS => SourceType::CommonJs,
    IsModule::Unknown => SourceType::Unambiguous,
  };
  ParserOptions {
    lang,
    source_type,
    ..Default::default()
  }
}

fn emit_diagnostics(
  context: &mut LoaderContext<RunnerContext>,
  source: &str,
  diagnostics: Vec<swc_next_ecma_ast::Diagnostic>,
  title: &str,
) -> rspack_error::Result<()> {
  let mut shared_source = None;
  for diagnostic in diagnostics {
    let source = shared_source.get_or_insert_with(|| Arc::<str>::from(source));
    let mut error = Error::from_shared_source(
      Some(Arc::clone(source)),
      diagnostic.span.start as usize,
      diagnostic.span.end as usize,
      title.into(),
      diagnostic.message.into_owned(),
    );
    error.help = diagnostic.help.map(|help| help.into_owned());
    if let Some(labels) = &mut error.labels {
      labels.extend(diagnostic.labels.into_iter().map(|label| Label {
        name: Some(label.message.into_owned()),
        offset: label.span.start as usize,
        len: label.span.end.saturating_sub(label.span.start) as usize,
      }));
    }
    if diagnostic.severity == Severity::Error {
      return Err(error);
    }
    error.severity = rspack_error::Severity::Warning;
    context.emit_diagnostic(Diagnostic::from(error).with_title(SWC_NEXT_LOADER_REQUEST));
  }
  Ok(())
}
