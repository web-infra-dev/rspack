use std::{
  cmp::Ordering,
  sync::{Arc, LazyLock},
};

use rayon::iter::{IntoParallelIterator, IntoParallelRefIterator, ParallelIterator};
use rspack_core::{
  ChunkUkey, Compilation, CompilationAfterProcessAssets, CompilationAssets,
  CompilationProcessAssets, CrossOriginLoading, ManifestAssetType,
  chunk_graph_chunk::ChunkId,
  rspack_sources::{ReplaceSource, Source},
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::plugin_hook;
use rspack_plugin_real_content_hash::RealContentHashPluginUpdateHash;
use rspack_util::placeholder::PlaceholderFinder;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use tokio::sync::RwLock;

use crate::{
  DIAGNOSTIC_CODE, DIAGNOSTIC_TITLE, IntegrityCallbackData, IntegrityHashLoading,
  SubresourceIntegrityPlugin, SubresourceIntegrityPluginInner,
  config::IntegrityHtmlPlugin,
  integrity::{SubresourceIntegrityHashFunction, compute_source_integrity},
  util::{PLACEHOLDER_PREFIX, make_placeholder, placeholder_len, use_any_hash},
};

static SRI_PLACEHOLDER: LazyLock<PlaceholderFinder> =
  LazyLock::new(|| PlaceholderFinder::new(PLACEHOLDER_PREFIX));

#[derive(Debug, Clone)]
struct ProcessChunkResult {
  pub file: String,
  pub source: Option<Arc<dyn Source>>,
  pub warnings: Vec<String>,
  pub placeholder: Option<String>,
  pub integrity: Option<String>,
}

fn process_chunks(
  hash_funcs: &Vec<SubresourceIntegrityHashFunction>,
  batches: Vec<Vec<ChunkUkey>>,
  compilation: &mut Compilation,
) -> HashMap<String, String> {
  let mut hash_by_placeholders = HashMap::default();
  let mut integrities = HashMap::default();

  if matches!(
    compilation.options.output.cross_origin_loading,
    CrossOriginLoading::Disable
  ) {
    compilation.push_diagnostic(
      Diagnostic::warn(
        DIAGNOSTIC_CODE.into(),
        r#"SRI requires a cross-origin policy, defaulting to "anonymous".
Set "output.crossOriginLoading" option to a value other than "false"
to make this warning go away.
See https://w3c.github.io/webappsec-subresource-integrity/#cross-origin-data-leakage"#
          .into(),
      )
      .with_title(DIAGNOSTIC_TITLE),
    );
  }

  for batch in batches {
    let chunks = batch
      .into_iter()
      .filter_map(|c| {
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .chunks
          .get(&c)
      })
      .collect::<Vec<_>>();

    let results = chunks
      .into_par_iter()
      .flat_map(|c| {
        let mut files = c.files().iter().map(|f| (c.id(), f)).collect::<Vec<_>>();
        files.sort_by(|a, b| {
          let a_file = a.1.split("?").next().expect("should have a file name");
          let b_file = b.1.split("?").next().expect("should have a file name");
          if a_file.ends_with(".css") {
            Ordering::Less
          } else if b_file.ends_with(".css") {
            Ordering::Greater
          } else {
            a_file.cmp(b_file)
          }
        });
        files
      })
      .map(|(chunk_id, file)| {
        if let Some((source, asset_type)) = compilation
          .assets()
          .get(file)
          .and_then(|a| a.get_source().map(|s| (s, a.get_info().asset_type)))
        {
          process_chunk_source(
            file,
            source.clone(),
            asset_type,
            chunk_id,
            hash_funcs,
            &hash_by_placeholders,
            compilation.options.output.hot_update_global.as_str(),
          )
        } else {
          ProcessChunkResult {
            file: file.clone(),
            source: None,
            warnings: vec![format!("No asset found for source path '{}'", file)],
            placeholder: None,
            integrity: None,
          }
        }
      })
      .collect::<Vec<_>>();

    let mut should_warn_content_hash = false;
    for result in results {
      for warning in result.warnings {
        compilation.push_diagnostic(
          Diagnostic::warn(DIAGNOSTIC_CODE.into(), warning).with_title(DIAGNOSTIC_TITLE),
        );
      }

      let Some(integrity) = result.integrity else {
        continue;
      };

      integrities.insert(result.file.clone(), integrity.clone());
      if let Some(placeholder) = result.placeholder {
        hash_by_placeholders.insert(placeholder, integrity.clone());
      }

      let real_content_hash = compilation.options.optimization.real_content_hash;

      if let Some(source) = result.source
        && let Some(error) = compilation
          .update_asset(&result.file, |_, info| {
            if use_any_hash(&info) && (info.content_hash.is_empty() || !real_content_hash) {
              should_warn_content_hash = true;
            }

            let mut new_info = info;
            new_info.content_hash.insert(integrity);
            Ok((Arc::new(source), new_info))
          })
          .err()
      {
        compilation.push_diagnostic(
          Diagnostic::error(
            DIAGNOSTIC_CODE.into(),
            format!("Failed to update asset '{}': {}", result.file, error),
          )
          .with_title(DIAGNOSTIC_TITLE),
        );
      }
    }
    if should_warn_content_hash {
      compilation.push_diagnostic(
        Diagnostic::warn(
          DIAGNOSTIC_CODE.into(),
          r#"Using [hash], [fullhash], [modulehash], or [chunkhash] can be risky
with SRI. The same applies to [contenthash] when "optimization.realContentHash" option is disabled. 
Use [contenthash] and ensure "optimization.realContentHash" option is enabled."#
            .into(),
        )
        .with_title(DIAGNOSTIC_TITLE),
      );
    }
  }

  integrities
}

fn process_chunk_source(
  file: &str,
  source: Arc<dyn Source>,
  asset_type: ManifestAssetType,
  chunk_id: Option<&ChunkId>,
  hash_funcs: &Vec<SubresourceIntegrityHashFunction>,
  hash_by_placeholders: &HashMap<String, String>,
  hot_update_global: &str,
) -> ProcessChunkResult {
  // generate new source
  let mut new_source = ReplaceSource::new(source.clone());

  let mut warnings = vec![];
  let source_content = source.source().into_string_lossy();
  if source_content.contains(hot_update_global) {
    warnings.push("This plugin may interfere with hot reloading. Consider disabling this plugin in development mode.".to_string());
  }

  // replace placeholders with integrity hash
  for (range, ()) in SRI_PLACEHOLDER.find_all(&source_content, placeholder_len) {
    let placeholder = &source_content[range.clone()];
    let replacement = hash_by_placeholders
      .get(placeholder)
      .map_or(placeholder, |i| i.as_str())
      .to_string();
    new_source.replace(range.start as u32, range.end as u32, replacement, None);
  }

  // compute self integrity and placeholder
  let integrity = compute_source_integrity(hash_funcs, &new_source);
  let placeholder = chunk_id.map(|id| make_placeholder(asset_type, hash_funcs, id.as_str()));

  ProcessChunkResult {
    file: file.to_string(),
    source: Some(Arc::new(new_source)),
    warnings,
    placeholder,
    integrity: Some(integrity),
  }
}

fn digest_chunks(compilation: &Compilation) -> Vec<Vec<ChunkUkey>> {
  let mut batches = vec![];
  let mut visited_chunk_groups = HashSet::default();
  let mut visited_chunks = HashSet::default();
  let mut batch_chunk_groups = compilation.entrypoints().values().collect::<Vec<_>>();

  while !batch_chunk_groups.is_empty() {
    let mut chunk_batch = vec![];
    let mut chunk_runtime_batch = vec![];
    for chunk_group in std::mem::take(&mut batch_chunk_groups) {
      if visited_chunk_groups.contains(chunk_group) {
        continue;
      }
      visited_chunk_groups.insert(chunk_group);
      if let Some(chunk_group) = compilation
        .build_chunk_graph_artifact
        .chunk_group_by_ukey
        .get(chunk_group)
      {
        batch_chunk_groups.extend(chunk_group.children.iter());
        batch_chunk_groups.extend(chunk_group.async_entrypoints_iterable());
        for chunk_ukey in chunk_group.chunks.iter() {
          if visited_chunks.contains(chunk_ukey) {
            continue;
          }
          let Some(chunk) = compilation
            .build_chunk_graph_artifact
            .chunk_graph
            .chunks
            .get(chunk_ukey)
          else {
            continue;
          };
          visited_chunks.insert(*chunk_ukey);
          if chunk.has_runtime(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey) {
            chunk_runtime_batch.push(*chunk_ukey);
          } else {
            chunk_batch.push(*chunk_ukey);
          }
        }
      }
    }
    batches.push(chunk_runtime_batch);
    batches.push(chunk_batch);
  }
  batches.reverse();
  batches
}

async fn add_minssing_integrities(
  assets: &CompilationAssets,
  integrities: Arc<RwLock<HashMap<String, String>>>,
  hash_func_names: &Vec<SubresourceIntegrityHashFunction>,
) {
  let new_integrities = {
    let integrities = integrities.read().await;
    assets
      .par_iter()
      .filter_map(|(src, asset)| {
        if integrities.contains_key(src) {
          return None;
        }
        asset.source.as_ref().map(|s| {
          let integrity = compute_source_integrity(hash_func_names, s.as_ref());
          (src.clone(), integrity)
        })
      })
      .collect::<HashMap<_, _>>()
  };

  integrities.write().await.extend(new_integrities);
}

#[plugin_hook(CompilationProcessAssets for SubresourceIntegrityPlugin, stage = Compilation::PROCESS_ASSETS_STAGE_OPTIMIZE_INLINE - 1)]
pub async fn handle_assets(&self, compilation: &mut Compilation) -> Result<()> {
  // Lazy loading puts placeholders in every chunk whose import() calls load other
  // chunks, so each chunk must be digested after all the chunks it holds hashes for.
  let batches = match self.options.hash_loading {
    IntegrityHashLoading::Eager => digest_chunks(compilation),
    IntegrityHashLoading::Lazy => SubresourceIntegrityPlugin::get_compilation_manifest(compilation)
      .digest_batches
      .clone(),
  };
  let integrities = process_chunks(&self.options.hash_func_names, batches, compilation);
  let compilation_integrities =
    SubresourceIntegrityPlugin::get_compilation_integrities_mut(compilation.id());
  compilation_integrities.write().await.extend(integrities);

  if matches!(
    self.options.html_plugin,
    IntegrityHtmlPlugin::NativePlugin | IntegrityHtmlPlugin::JavaScriptPlugin
  ) {
    add_minssing_integrities(
      compilation.assets(),
      compilation_integrities.clone(),
      &self.options.hash_func_names,
    )
    .await;
  }

  if matches!(
    self.options.html_plugin,
    IntegrityHtmlPlugin::JavaScriptPlugin
  ) && let Some(integrity_callback) = &self.options.integrity_callback
  {
    integrity_callback(IntegrityCallbackData {
      integerities: compilation_integrities.read().await.clone(),
    })
    .await?;
  }

  Ok(())
}

#[plugin_hook(CompilationAfterProcessAssets for SubresourceIntegrityPlugin)]
pub async fn detect_unresolved_integrity(
  &self,
  compilation: &Compilation,
  diagnostics: &mut Vec<Diagnostic>,
) -> Result<()> {
  let mut contain_unresolved_files = vec![];
  for chunk in compilation
    .build_chunk_graph_artifact
    .chunk_graph
    .chunks
    .values()
  {
    for file in chunk.files() {
      if let Some(source) = compilation.assets().get(file).and_then(|a| a.get_source())
        && source
          .source()
          .into_string_lossy()
          .contains(PLACEHOLDER_PREFIX)
      {
        contain_unresolved_files.push(file.clone());
      }
    }
  }

  for file in contain_unresolved_files {
    diagnostics.push(
      Diagnostic::error(
        DIAGNOSTIC_CODE.into(),
        format!("Asset {file} contains unresolved integrity placeholders"),
      )
      .with_title(DIAGNOSTIC_TITLE),
    );
  }
  Ok(())
}

#[plugin_hook(RealContentHashPluginUpdateHash for SubresourceIntegrityPlugin)]
pub async fn update_hash(
  &self,
  compilation: &Compilation,
  assets: &[Arc<dyn Source>],
  old_hash: &str,
) -> Result<Option<String>> {
  let compilation_integrities =
    SubresourceIntegrityPlugin::get_compilation_integrities_mut(compilation.id());
  let key = compilation_integrities
    .read()
    .await
    .iter()
    .find_map(|(k, v)| if v == old_hash { Some(k.clone()) } else { None });
  if let (Some(key), Some(asset)) = (key, assets.first()) {
    let new_integrity = compute_source_integrity(&self.options.hash_func_names, asset.as_ref());
    compilation_integrities
      .write()
      .await
      .insert(key, new_integrity.clone());
    return Ok(Some(new_integrity));
  }
  Ok(None)
}
