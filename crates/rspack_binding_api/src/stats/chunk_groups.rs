use napi_derive::napi;
use rayon::prelude::*;
use rspack_core::{ChunkGroup, ChunkGroupOrderKey, ChunkGroupUkey, sort_chunk_groups_by_order};
use rspack_util::sort::SortExt;
use rustc_hash::FxHashSet;

use super::{JsStatsChunkId, JsStatsOptions, Stats, to_js_stats_chunk_id};

#[napi(object, object_from_js = false)]
pub struct JsStatsChunkGroupAsset<'a> {
  pub name: &'a str,
  pub size: f64,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsChunkGroup<'a> {
  pub name: &'a str,
  #[napi(ts_type = "Array<string | number>")]
  pub chunks: Vec<JsStatsChunkId<'a>>,
  pub assets: Vec<JsStatsChunkGroupAsset<'a>>,
  pub assets_size: f64,
  pub auxiliary_assets: Option<Vec<JsStatsChunkGroupAsset<'a>>>,
  pub auxiliary_assets_size: Option<f64>,
  pub is_over_size_limit: Option<bool>,
  pub children: Option<JsStatsChunkGroupChildren<'a>>,
  pub child_assets: Option<JsStatsChildGroupChildAssets<'a>>,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsChildGroupChildAssets<'a> {
  pub preload: Option<Vec<&'a str>>,
  pub prefetch: Option<Vec<&'a str>>,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsChunkGroupChildren<'a> {
  pub preload: Option<Vec<JsStatsChunkGroup<'a>>>,
  pub prefetch: Option<Vec<JsStatsChunkGroup<'a>>>,
}

impl<'a> Stats<'a> {
  fn get_chunk_group(
    &self,
    name: &'a str,
    ukey: &ChunkGroupUkey,
    auxiliary: bool,
    children: bool,
  ) -> JsStatsChunkGroup<'a> {
    let graph = self.chunks();
    let group = graph.chunk_group_by_ukey.expect_get(ukey);
    let mut chunks = Vec::with_capacity(group.chunks.len());
    let mut assets = Vec::new();
    let mut auxiliary_assets = auxiliary.then(Vec::new);
    let asset = |name: &'a String| JsStatsChunkGroupAsset {
      name,
      size: self
        .compilation
        .assets()
        .get(name)
        .and_then(|asset| asset.get_source())
        .map_or(0., |source| source.size() as f64),
    };
    for key in &group.chunks {
      let chunk = graph.chunk_by_ukey.expect_get(key);
      if let Some(id) = chunk.id() {
        chunks.push(to_js_stats_chunk_id(id.as_str()));
      }
      assets.extend(chunk.files().iter().map(asset));
      if let Some(auxiliary) = &mut auxiliary_assets {
        auxiliary.extend(chunk.auxiliary_files().iter().map(asset));
      }
    }

    let (children, child_assets) = if children {
      let by_order = |key| {
        let groups = self
          .ordered_children(group.children_iterable(), &key)
          .map(|child| {
            self.get_chunk_group(
              child.name().unwrap_or_default(),
              &child.ukey,
              auxiliary,
              false,
            )
          })
          .collect::<Vec<_>>();
        let mut seen = FxHashSet::default();
        let files = groups
          .iter()
          .flat_map(|group| group.assets.iter().map(|asset| asset.name))
          .filter(|file| seen.insert(*file))
          .collect::<Vec<_>>();
        (
          (!groups.is_empty()).then_some(groups),
          (!files.is_empty()).then_some(files),
        )
      };
      let (preload, preload_assets) = by_order(ChunkGroupOrderKey::Preload);
      let (prefetch, prefetch_assets) = by_order(ChunkGroupOrderKey::Prefetch);
      (
        Some(JsStatsChunkGroupChildren { preload, prefetch }),
        Some(JsStatsChildGroupChildAssets {
          preload: preload_assets,
          prefetch: prefetch_assets,
        }),
      )
    } else {
      (None, None)
    };

    JsStatsChunkGroup {
      name,
      chunks,
      assets_size: assets.iter().fold(0.0, |total, asset| total + asset.size),
      assets,
      auxiliary_assets_size: auxiliary_assets
        .as_ref()
        .map(|assets| assets.iter().fold(0.0, |total, asset| total + asset.size)),
      auxiliary_assets,
      children,
      child_assets,
      is_over_size_limit: group.is_over_size_limit(),
    }
  }

  pub(super) fn get_entrypoints(&self, options: &JsStatsOptions) -> Vec<JsStatsChunkGroup<'a>> {
    if self.module_graph().is_none() {
      return Vec::new();
    }
    self
      .chunks()
      .entrypoints
      .par_iter()
      .map(|(name, key)| {
        self.get_chunk_group(
          name,
          key,
          options.chunk_group_auxiliary,
          options.chunk_group_children,
        )
      })
      .collect()
  }

  pub(super) fn get_named_chunk_groups(
    &self,
    options: &JsStatsOptions,
  ) -> Vec<JsStatsChunkGroup<'a>> {
    if self.module_graph().is_none() {
      return Vec::new();
    }
    let mut groups: Vec<_> = self
      .chunks()
      .named_chunk_groups
      .par_iter()
      .map(|(name, key)| {
        self.get_chunk_group(
          name,
          key,
          options.chunk_group_auxiliary,
          options.chunk_group_children,
        )
      })
      .collect();
    groups.sort_by_dyn(&|a, b| a.name.cmp(b.name));
    groups
  }

  // Both chunk and group output use the same preload/prefetch order. The
  // caller has already checked that the module graph is available for ties.
  pub(super) fn ordered_children(
    &self,
    children: impl Iterator<Item = &'a ChunkGroupUkey>,
    key: &ChunkGroupOrderKey,
  ) -> impl Iterator<Item = &'a ChunkGroup> {
    let groups = &self.chunks().chunk_group_by_ukey;
    let mut ordered = children
      .filter_map(|id| {
        let child = groups.get(id)?;
        let options = child.kind.get_normal_options()?;
        let order = match key {
          ChunkGroupOrderKey::Prefetch => options.prefetch_order,
          ChunkGroupOrderKey::Preload => options.preload_order,
        }?;
        Some((order, child))
      })
      .collect::<Vec<_>>();
    sort_chunk_groups_by_order(
      &mut ordered,
      |&(order, child)| (order, child.ukey),
      groups,
      &self.compilation.build_chunk_graph_artifact.chunk_graph,
      self.compilation.get_module_graph(),
    );
    ordered.into_iter().map(|(_, child)| child)
  }
}
