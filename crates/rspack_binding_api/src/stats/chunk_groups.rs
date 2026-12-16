use std::cmp::Ordering;

use napi_derive::napi;
use rayon::prelude::*;
use rspack_core::{
  Chunk, ChunkByUkey, ChunkGraph, ChunkGroup, ChunkGroupByUkey, ChunkGroupOrderKey, ChunkGroupUkey,
  ModuleGraph, compare_chunks_iterables,
};
use rustc_hash::FxHashSet;

use super::{JsStatsChunkId, Stats, to_js_stats_chunk_id};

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
    module_graph: &ModuleGraph,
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
        let groups = ordered_children(
          group,
          key,
          &graph.chunk_group_by_ukey,
          &graph.chunk_graph,
          module_graph,
        )
        .into_iter()
        .map(|child| {
          let name = graph
            .chunk_group_by_ukey
            .expect_get(&child)
            .name()
            .unwrap_or_default();
          self.get_chunk_group(module_graph, name, &child, auxiliary, false)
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

  pub(super) fn get_entrypoints(
    &self,
    chunk_group_auxiliary: bool,
    chunk_group_children: bool,
  ) -> Vec<JsStatsChunkGroup<'a>> {
    let Some(module_graph) = self.module_graph() else {
      return vec![];
    };
    self
      .chunks()
      .entrypoints
      .par_iter()
      .map(|(name, ukey)| {
        self.get_chunk_group(
          module_graph,
          name,
          ukey,
          chunk_group_auxiliary,
          chunk_group_children,
        )
      })
      .collect()
  }

  pub(super) fn get_named_chunk_groups(
    &self,
    chunk_group_auxiliary: bool,
    chunk_group_children: bool,
  ) -> Vec<JsStatsChunkGroup<'a>> {
    let Some(module_graph) = self.module_graph() else {
      return vec![];
    };
    let mut named_chunk_groups: Vec<JsStatsChunkGroup> = self
      .chunks()
      .named_chunk_groups
      .par_iter()
      .map(|(name, ukey)| {
        self.get_chunk_group(
          module_graph,
          name,
          ukey,
          chunk_group_auxiliary,
          chunk_group_children,
        )
      })
      .collect();
    named_chunk_groups.sort_unstable_by_key(|e| e.name);
    named_chunk_groups
  }
}

fn ordered_children(
  group: &ChunkGroup,
  key: ChunkGroupOrderKey,
  groups: &ChunkGroupByUkey,
  chunk_graph: &ChunkGraph,
  module_graph: &ModuleGraph,
) -> Vec<ChunkGroupUkey> {
  let mut list = Vec::new();
  for child in group.children_iterable() {
    if let Some(child) = groups.get(child)
      && let Some(options) = child.kind.get_normal_options()
      && let Some(order) = match key {
        ChunkGroupOrderKey::Prefetch => options.prefetch_order,
        ChunkGroupOrderKey::Preload => options.preload_order,
      }
    {
      list.push((order, child.ukey));
    }
  }
  list.sort_by(|a, b| {
    b.0
      .cmp(&a.0)
      .then_with(|| compare_chunk_group_with_graph(&a.1, &b.1, groups, chunk_graph, module_graph))
  });
  list.into_iter().map(|(_, key)| key).collect()
}

fn compare_chunk_group_with_graph(
  ukey_a: &ChunkGroupUkey,
  ukey_b: &ChunkGroupUkey,
  chunk_group_by_ukey: &ChunkGroupByUkey,
  chunk_graph: &ChunkGraph,
  module_graph: &ModuleGraph,
) -> Ordering {
  let chunks_a = &chunk_group_by_ukey.expect_get(ukey_a).chunks;
  let chunks_b = &chunk_group_by_ukey.expect_get(ukey_b).chunks;
  match chunks_a.len().cmp(&chunks_b.len()) {
    Ordering::Less => Ordering::Greater,
    Ordering::Greater => Ordering::Less,
    Ordering::Equal => compare_chunks_iterables(chunk_graph, module_graph, chunks_a, chunks_b),
  }
}

pub(super) fn get_chunk_child_ids_by_order<'a>(
  chunk: &Chunk,
  order_key: &ChunkGroupOrderKey,
  chunk_group_by_ukey: &ChunkGroupByUkey,
  chunk_by_ukey: &'a ChunkByUkey,
  chunk_graph: &ChunkGraph,
  module_graph: &ModuleGraph,
) -> Option<Vec<&'a str>> {
  let mut list = vec![];
  for group_ukey in chunk.get_sorted_groups_iter(chunk_group_by_ukey) {
    let group = chunk_group_by_ukey.expect_get(group_ukey);
    if group
      .chunks
      .last()
      .is_some_and(|chunk_ukey| chunk_ukey.eq(&chunk.ukey()))
    {
      for child_group_ukey in group.children_iterable() {
        let child_group = chunk_group_by_ukey.expect_get(child_group_ukey);
        if let Some(order) = child_group
          .kind
          .get_normal_options()
          .and_then(|o| match order_key {
            ChunkGroupOrderKey::Prefetch => o.prefetch_order,
            ChunkGroupOrderKey::Preload => o.preload_order,
          })
        {
          list.push((order, *child_group_ukey));
        }
      }
    }
  }

  list.sort_by(|a, b| {
    let order = b.0.cmp(&a.0);
    match order {
      Ordering::Equal => {
        compare_chunk_group_with_graph(&a.1, &b.1, chunk_group_by_ukey, chunk_graph, module_graph)
      }
      _ => order,
    }
  });

  let mut chunk_ids = vec![];
  for (_, child_group_ukey) in list {
    let child_group = chunk_group_by_ukey.expect_get(&child_group_ukey);
    for chunk_ukey in child_group.chunks.iter() {
      if let Some(chunk_id) = chunk_by_ukey.expect_get(chunk_ukey).id() {
        chunk_ids.push(chunk_id.as_str());
      }
    }
  }

  if chunk_ids.is_empty() {
    return None;
  }

  Some(chunk_ids)
}
