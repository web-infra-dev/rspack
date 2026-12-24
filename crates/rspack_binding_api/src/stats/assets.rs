use napi_derive::napi;
use rspack_core::Chunk;
use rspack_util::sort::SortExt;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use super::{JsStatsChunkId, Stats, to_js_stats_chunk_id};

#[napi(object, object_from_js = false)]
pub struct JsStatsAsset<'a> {
  pub r#type: &'a str,
  pub name: &'a str,
  pub info: JsStatsAssetInfo<'a>,
  pub size: f64,
  pub emitted: bool,
  pub chunk_names: Vec<&'a str>,
  pub chunk_id_hints: Vec<&'a str>,
  #[napi(ts_type = "Array<string | number | undefined | null>")]
  pub chunks: Vec<Option<JsStatsChunkId<'a>>>,
  pub auxiliary_chunk_names: Vec<&'a str>,
  pub auxiliary_chunk_id_hints: Vec<&'a str>,
  #[napi(ts_type = "Array<string | number | undefined | null>")]
  pub auxiliary_chunks: Vec<Option<JsStatsChunkId<'a>>>,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsAssetInfo<'a> {
  pub minimized: Option<bool>,
  pub development: Option<bool>,
  pub hot_module_replacement: Option<bool>,
  pub source_filename: Option<&'a str>,
  pub copied: Option<bool>,
  pub immutable: Option<bool>,
  pub javascript_module: Option<bool>,
  pub chunkhash: Vec<&'a str>,
  pub contenthash: Vec<&'a str>,
  pub fullhash: Vec<&'a str>,
  pub related: Vec<JsStatsAssetInfoRelated<'a>>,
  pub is_over_size_limit: Option<bool>,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsAssetInfoRelated<'a> {
  pub name: &'a str,
  pub value: Vec<&'a str>,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsAssetsByChunkName<'a> {
  pub name: &'a str,
  pub files: Vec<&'a str>,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsGetAssets<'a> {
  pub assets: Vec<JsStatsAsset<'a>>,
  pub assets_by_chunk_name: Vec<JsStatsAssetsByChunkName<'a>>,
}

#[derive(Default)]
struct AssetChunks<'a> {
  ids: Vec<Option<&'a str>>,
  names: Vec<&'a str>,
  hints: Vec<&'a str>,
}

impl<'a> AssetChunks<'a> {
  fn push(&mut self, chunk: &'a Chunk) {
    self.ids.push(chunk.id().map(|id| id.as_str()));
    self.names.extend(chunk.name());
    self
      .hints
      .extend(chunk.id_name_hints().iter().map(String::as_str));
  }

  fn sort(&mut self) {
    self.names.sort_introsort();
    self.hints.sort_introsort();
    self.ids.sort_introsort();
  }
}

impl<'a> Stats<'a> {
  pub(super) fn get_assets(&self) -> JsStatsGetAssets<'a> {
    let mut primary_files = HashMap::<&str, AssetChunks>::default();
    let mut auxiliary_files = HashMap::<&str, AssetChunks>::default();
    let mut by_name = HashMap::<&str, Vec<&str>>::default();
    for chunk in self.chunks().chunk_by_ukey.values() {
      for file in chunk.files() {
        primary_files.entry(file).or_default().push(chunk);
      }
      for file in chunk.auxiliary_files() {
        auxiliary_files.entry(file).or_default().push(chunk);
      }
    }
    // Preserve assetsByChunkName key order, including files without a source.
    for (&file, chunks) in &primary_files {
      for &name in &chunks.names {
        by_name.entry(name).or_default().push(file);
      }
    }
    let assets = self.compilation.assets();
    // Source maps belong to their parent asset. Skip them before reading sizes or hashes.
    let related_maps = assets
      .values()
      .filter_map(|asset| asset.info.related.source_map.as_deref())
      .collect::<HashSet<_>>();
    let mut assets = assets
      .iter()
      .filter_map(|(name, asset)| {
        if related_maps.contains(name.as_str()) {
          return None;
        }
        let source = asset.get_source()?;
        let mut primary = primary_files.remove(name.as_str()).unwrap_or_default();
        let mut auxiliary = auxiliary_files.remove(name.as_str()).unwrap_or_default();
        primary.sort();
        auxiliary.sort();
        let info = &asset.info;
        Some(JsStatsAsset {
          r#type: "asset",
          name,
          size: source.size() as f64,
          chunks: primary
            .ids
            .into_iter()
            .map(|id| id.map(to_js_stats_chunk_id))
            .collect(),
          chunk_names: primary.names,
          chunk_id_hints: primary.hints,
          auxiliary_chunks: auxiliary
            .ids
            .into_iter()
            .map(|id| id.map(to_js_stats_chunk_id))
            .collect(),
          auxiliary_chunk_names: auxiliary.names,
          auxiliary_chunk_id_hints: auxiliary.hints,
          info: JsStatsAssetInfo {
            related: info.related.source_map.as_deref().map_or_default(|map| {
              vec![JsStatsAssetInfoRelated {
                name: "sourceMap",
                value: vec![map],
              }]
            }),
            fullhash: info.full_hash.iter().map(|s| s.as_str()).collect(),
            chunkhash: info.chunk_hash.iter().map(|s| s.as_str()).collect(),
            contenthash: info.content_hash.iter().map(|s| s.as_str()).collect(),
            minimized: info.minimized,
            immutable: info.immutable,
            javascript_module: info.javascript_module,
            development: info.development,
            hot_module_replacement: info.hot_module_replacement,
            source_filename: info.source_filename.as_deref(),
            copied: info.copied,
            is_over_size_limit: info.is_over_size_limit,
          },
          emitted: self.compilation.emitted_assets.contains(name),
        })
      })
      .collect::<Vec<_>>();
    assets.sort_by_dyn(&|a, b| b.size.total_cmp(&a.size).then_with(|| a.name.cmp(b.name)));
    let assets_by_chunk_name = by_name
      .into_iter()
      .map(|(name, mut files)| {
        files.sort_introsort();
        JsStatsAssetsByChunkName { name, files }
      })
      .collect();
    JsStatsGetAssets {
      assets,
      assets_by_chunk_name,
    }
  }
}
