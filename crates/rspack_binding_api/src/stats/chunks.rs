use napi::{
  Env,
  bindgen_prelude::{Result, ToNapiValue},
  sys::napi_value,
};
use napi_derive::napi;
use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  BoxRuntimeModule, Chunk, ChunkByUkey, ChunkGraph, ChunkGroupByUkey, ChunkGroupOrderKey,
  ModuleGraph, OriginRecord, SourceType, rspack_sources::BoxSource,
};
use rspack_util::sort::SortExt;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use super::{
  JsStatsChunkId, JsStatsSizes, ModuleSnapshotRegistry, ModuleTable, PackedReasons, StatsModule,
  modules::{ModuleCollector, sort_modules},
  to_js_optional_stats_chunk_ids, to_js_stats_chunk_id,
};

pub(super) struct StatsChunk<'a> {
  pub(super) chunk: &'a Chunk,
  runtime: Vec<String>,
  files: Vec<&'a str>,
  auxiliary_files: Vec<&'a str>,
  id: Option<&'a str>,
  entry: bool,
  initial: bool,
  size: f64,
  pub(super) modules: Option<Vec<StatsModule<'a>>>,
  parents: Option<Vec<&'a str>>,
  children: Option<Vec<&'a str>>,
  siblings: Option<Vec<&'a str>>,
  children_by_order: HashMap<String, Vec<JsStatsChunkId<'a>>>,
  sizes: HashMap<SourceType, f64>,
  origins: Option<Vec<&'a OriginRecord>>,
  id_hints: Vec<&'a str>,
  hash: Option<&'a str>,
}

#[napi(object, object_from_js = false)]
pub struct JsOriginRecord<'a> {
  #[napi(ts_type = "ModuleSnapshot")]
  pub module: Option<napi_value>,
  pub loc: String,
  pub request: &'a str,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsChunk<'a> {
  pub r#type: &'a str,
  pub files: Vec<&'a str>,
  pub auxiliary_files: Vec<&'a str>,
  #[napi(ts_type = "string | number | undefined")]
  pub id: Option<JsStatsChunkId<'a>>,
  pub id_hints: Vec<&'a str>,
  pub hash: Option<&'a str>,
  pub entry: bool,
  pub initial: bool,
  pub names: Vec<&'a str>,
  pub size: f64,
  #[napi(ts_type = "Array<string | number> | undefined")]
  pub parents: Option<Vec<JsStatsChunkId<'a>>>,
  #[napi(ts_type = "Array<string | number> | undefined")]
  pub children: Option<Vec<JsStatsChunkId<'a>>>,
  #[napi(ts_type = "Array<string | number> | undefined")]
  pub siblings: Option<Vec<JsStatsChunkId<'a>>>,
  #[napi(ts_type = "Record<string, Array<string | number>>")]
  pub children_by_order: HashMap<String, Vec<JsStatsChunkId<'a>>>,
  pub runtime: Vec<String>,
  pub reason: Option<&'a str>,
  pub rendered: bool,
  #[napi(ts_type = "Record<string, number>")]
  pub sizes: JsStatsSizes,
  pub origins: Option<Vec<JsOriginRecord<'a>>>,
  pub module_list_id: Option<u32>,
}

impl<'a> JsStatsChunk<'a> {
  fn from_stats(
    stats: StatsChunk<'a>,
    module_list_id: Option<u32>,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<Self> {
    let mut sizes: Vec<_> = stats.sizes.into_iter().collect();
    sizes.sort_by_dyn(&|(a, _), (b, _)| a.as_str().cmp(b.as_str()));

    Ok(Self {
      r#type: "chunk",
      files: stats.files,
      auxiliary_files: stats.auxiliary_files,
      id: stats.id.map(to_js_stats_chunk_id),
      entry: stats.entry,
      initial: stats.initial,
      names: stats.chunk.name().into_iter().collect(),
      size: stats.size,
      module_list_id,
      parents: to_js_optional_stats_chunk_ids(stats.parents),
      children: to_js_optional_stats_chunk_ids(stats.children),
      siblings: to_js_optional_stats_chunk_ids(stats.siblings),
      children_by_order: stats.children_by_order,
      runtime: stats.runtime,
      sizes: JsStatsSizes(sizes),
      reason: stats.chunk.chunk_reason(),
      rendered: stats.chunk.rendered(),
      origins: stats
        .origins
        .map(|origins| {
          origins
            .into_iter()
            .map(|origin| {
              let module = origin
                .module
                .map(|identifier| snapshots.module_reference(identifier, false, true))
                .transpose()?;
              Ok(JsOriginRecord {
                module,
                loc: origin.loc.as_ref().map_or_default(|loc| loc.to_string()),
                request: origin.request.as_deref().unwrap_or_default(),
              })
            })
            .collect::<Result<_>>()
        })
        .transpose()?,
      id_hints: stats.id_hints,
      hash: stats.hash,
    })
  }
}

impl<'a> ModuleCollector<'_, 'a> {
  pub(super) fn get_chunks(&self) -> Vec<StatsChunk<'a>> {
    let Some(chunk_hashes_artifact) = self.stats.try_chunk_hashes_artifact() else {
      return Vec::new();
    };
    let module_graph = self.build.get_module_graph();
    let options = self.options;
    let graph = self.stats.chunks();
    let chunk_graph = &graph.chunk_graph;
    let chunk_group_by_ukey = &graph.chunk_group_by_ukey;
    let compilation = self.stats.compilation;

    let mut chunks: Vec<StatsChunk> = graph
      .chunk_by_ukey
      .values()
      .collect::<Vec<_>>()
      .into_par_iter()
      .map(|c| {
        let mut files: Vec<_> = c.files().iter().map(String::as_str).collect();
        files.sort_introsort();
        let mut auxiliary_files: Vec<_> = c.auxiliary_files().iter().map(String::as_str).collect();
        auxiliary_files.sort_introsort();

        let chunk_modules = if options.chunk_modules {
          let root_modules = chunk_graph
            .get_chunk_root_modules(
              &c.ukey(),
              module_graph,
              self.cache,
              self.side_effects,
              self.exports,
            )
            .into_iter()
            .collect::<IdentifierSet>();
          let mut chunk_modules: Vec<_> = chunk_graph
            .get_chunk_modules_identifier(&c.ukey())
            .iter()
            .filter_map(|id| module_graph.module_by_identifier(id))
            .map(|m| self.get_module(m, false, Some(&root_modules)))
            .collect();
          sort_modules(&mut chunk_modules);
          Some(chunk_modules)
        } else {
          None
        };

        let (parents, children, siblings) = options
          .chunk_relations
          .then(|| get_chunk_relations(c, &graph.chunk_group_by_ukey, &graph.chunk_by_ukey))
          .map_or((None, None, None), |(parents, children, siblings)| {
            (Some(parents), Some(children), Some(siblings))
          });

        let mut children_by_order = HashMap::default();
        let groups = c
          .get_sorted_groups_iter(chunk_group_by_ukey)
          .map(|key| chunk_group_by_ukey.expect_get(key))
          .filter(|group| group.chunks.last() == Some(&c.ukey()))
          .collect::<Vec<_>>();
        for order in [ChunkGroupOrderKey::Prefetch, ChunkGroupOrderKey::Preload] {
          let children = groups.iter().flat_map(|group| group.children_iterable());
          let ids: Vec<_> = self
            .stats
            .ordered_children(children, &order)
            .flat_map(|child| &child.chunks)
            .filter_map(|key| graph.chunk_by_ukey.expect_get(key).id())
            .map(|id| to_js_stats_chunk_id(id.as_str()))
            .collect();
          if !ids.is_empty() {
            children_by_order.insert(order.to_string(), ids);
          }
        }

        let origins = options.chunk_origins.unwrap_or(false).then(|| {
          let mut groups = c.groups().iter().collect::<Vec<_>>();
          groups.sort_introsort();
          groups
            .into_iter()
            .flat_map(|key| chunk_group_by_ukey.expect_get(key).origins())
            .collect()
        });

        let mut id_hints = c
          .id_name_hints()
          .iter()
          .map(|s| s.as_str())
          .collect::<Vec<_>>();
        id_hints.sort_introsort();

        let (size, sizes) = chunk_sizes(
          &c.ukey(),
          chunk_graph,
          module_graph,
          &compilation.runtime_modules,
          &compilation.runtime_modules_code_generation_source,
        );
        StatsChunk {
          chunk: c,
          runtime: c
            .runtime()
            .iter(&compilation.runtime_names)
            .map(|name| name.to_string())
            .collect(),
          files,
          auxiliary_files,
          id: c.id().map(|id| id.as_str()),
          id_hints,
          entry: c.has_entry_module(chunk_graph),
          initial: c.can_be_initial(&graph.chunk_group_by_ukey),
          size,
          modules: chunk_modules,
          parents,
          children,
          siblings,
          children_by_order,
          sizes,
          origins,
          hash: c.rendered_hash(
            chunk_hashes_artifact,
            compilation.options.output.hash_digest_length,
          ),
        }
      })
      .collect();

    // make result deterministic
    chunks.sort_by_dyn(&|a, b| match (a.id, b.id) {
      (Some(a), Some(b)) => a.cmp(b),
      (Some(_), None) => std::cmp::Ordering::Less,
      (None, Some(_)) => std::cmp::Ordering::Greater,
      (None, None) => (a.size as u32).cmp(&(b.size as u32)),
    });
    chunks
  }
}

fn get_chunk_relations<'a>(
  chunk: &Chunk,
  chunk_group_by_ukey: &'a ChunkGroupByUkey,
  chunk_by_ukey: &'a ChunkByUkey,
) -> (Vec<&'a str>, Vec<&'a str>, Vec<&'a str>) {
  let mut parents = HashSet::default();
  let mut children = HashSet::default();
  let mut siblings = HashSet::default();

  for cg in chunk.groups() {
    if let Some(cg) = chunk_group_by_ukey.get(cg) {
      for p in &cg.parents {
        if let Some(pg) = chunk_group_by_ukey.get(p) {
          for c in &pg.chunks {
            if let Some(c) = chunk_by_ukey.get(c)
              && let Some(id) = c.id()
            {
              parents.insert(id.as_str());
            }
          }
        }
      }

      for p in &cg.children {
        if let Some(pg) = chunk_group_by_ukey.get(p) {
          for c in &pg.chunks {
            if let Some(c) = chunk_by_ukey.get(c)
              && let Some(id) = c.id()
            {
              children.insert(id.as_str());
            }
          }
        }
      }

      for c in &cg.chunks {
        if let Some(c) = chunk_by_ukey.get(c)
          && c.id() != chunk.id()
          && let Some(id) = c.id()
        {
          siblings.insert(id.as_str());
        }
      }
    }
  }

  let mut parents = Vec::from_iter(parents);
  let mut children = Vec::from_iter(children);
  let mut siblings = Vec::from_iter(siblings);

  parents.sort_introsort();
  children.sort_introsort();
  siblings.sort_introsort();

  (parents, children, siblings)
}

fn chunk_sizes(
  chunk: &rspack_core::ChunkUkey,
  chunk_graph: &ChunkGraph,
  module_graph: &ModuleGraph,
  runtime_modules: &IdentifierMap<BoxRuntimeModule>,
  runtime_modules_code_generation_source: &IdentifierMap<BoxSource>,
) -> (f64, HashMap<SourceType, f64>) {
  let mut sizes = HashMap::<SourceType, f64>::default();
  let mut total = 0.;
  let modules = chunk_graph.get_chunk_modules_identifier(chunk);
  for identifier in modules {
    if let Some(module) = module_graph.module_by_identifier(identifier) {
      let mut module_size = 0.;
      for source_type in module.source_types(module_graph) {
        let size = module.size(Some(source_type));
        module_size += size;
        *sizes.entry(*source_type).or_default() += size;
      }
      total += module_size;
    } else {
      *sizes.entry(SourceType::Runtime).or_default() += get_runtime_module_size(
        identifier,
        runtime_modules,
        runtime_modules_code_generation_source,
      );
    }
  }
  // Runtime contributes to sizes.runtime only. A runtime can also be in modules.
  for id in chunk_graph.get_chunk_runtime_modules_iterable(chunk) {
    if !modules.contains(id) || module_graph.module_by_identifier(id).is_some() {
      *sizes.entry(SourceType::Runtime).or_default() +=
        get_runtime_module_size(id, runtime_modules, runtime_modules_code_generation_source);
    }
  }
  (total, sizes)
}

fn get_runtime_module_size(
  identifier: &rspack_core::ModuleIdentifier,
  runtime_modules: &IdentifierMap<BoxRuntimeModule>,
  runtime_modules_code_generation_source: &IdentifierMap<BoxSource>,
) -> f64 {
  let Some(runtime_module) = runtime_modules.get(identifier) else {
    return 0f64;
  };
  let size = runtime_module.size(Some(&SourceType::Runtime));
  if size == 0f64 {
    runtime_modules_code_generation_source
      .get(identifier)
      .map_or(0f64, |source| source.size() as f64)
  } else {
    size
  }
}

pub(super) fn write_chunks<'a>(
  env: &Env,
  chunks: Vec<StatsChunk<'a>>,
  mut module_table: Option<&mut ModuleTable<'_>>,
  mut reasons: Option<&mut PackedReasons<'a>>,
  snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
) -> Result<napi_value> {
  let len = u32::try_from(chunks.len())
    .map_err(|_| napi::Error::from_reason("Stats chunk count exceeds the u32 range"))?;
  let mut array = env.create_array(len)?;
  for (index, mut chunk) in chunks.into_iter().enumerate() {
    let modules = chunk.modules.take();
    let list_id = if let Some(modules) = &modules {
      Some(
        module_table
          .as_mut()
          .expect("chunk module table is enabled")
          .reserve_list(modules.len())?,
      )
    } else {
      None
    };
    let chunk = JsStatsChunk::from_stats(chunk, list_id, snapshots)?;
    env.run_in_scope(|| array.set(index as u32, chunk))?;
    if let (Some(list_id), Some(modules)) = (list_id, modules) {
      module_table
        .as_mut()
        .expect("chunk module table is enabled")
        .write_list(list_id, modules, reasons.as_deref_mut(), snapshots)?;
    }
  }
  unsafe { ToNapiValue::to_napi_value(env.raw(), array) }
}
