//! Parallelize only independent roots of the delayed queue. Each worker owns
//! the same membership and order maps that the serial DFS would build. Group
//! creation and availability propagation stay on the original ordered queues.

use std::sync::Arc;

use arrayvec::ArrayVec;
use parking_lot::Mutex;
use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};

use super::{
  BlockConnectionMap, BlockModules, BlockRuntime, ChunkGroupInfo, CodeSplitter,
  DependenciesBlockIdentifier, LeaveModule, ProcessBlock, QueueAction,
  get_or_extract_block_modules,
};
use crate::{AsyncDependenciesBlockId, ChunkGraph, ChunkUkey, Compilation, ModuleIdentifier};

// Bound live DFS stacks and results independently of the number of imports in a route table.
const MIN_BATCH: usize = 2;
const MAX_BATCH: usize = u64::BITS as usize;
// Bound the scheduling probe even for cycles and high fan-out. Never evaluate
// dependency conditions or materialize additional block data just to schedule.
const PROBE_LIMIT: usize = 32;

// A batch shares a runtime. Existing entries are read without locking. On a miss,
// extract a root and all its nested blocks together, once even for shared subtrees.
struct BatchModules<'a> {
  runtime: BlockRuntime,
  cached: Option<&'a BlockConnectionMap>,
  missing: [Mutex<BlockConnectionMap>; 64],
}

impl BatchModules<'_> {
  fn get(
    &self,
    block: DependenciesBlockIdentifier,
    splitter: &CodeSplitter,
    compilation: &Compilation,
  ) -> Arc<BlockModules> {
    if let Some(modules) = self.cached.and_then(|cache| cache.get(&block)) {
      return modules.clone();
    }
    let hash = block.get_root_block().precomputed_hash() as usize;
    get_or_extract_block_modules(
      block,
      &self.runtime.0,
      compilation,
      &splitter.prepared_blocks_map,
      &splitter.prepared_connection_map,
      &mut self.missing[hash % self.missing.len()].lock(),
    )
  }
}

struct Traversal {
  root: ProcessBlock,
  info: ChunkGroupInfo,
  modules: IdentifierSet,
  pre_indices: IdentifierMap<u32>,
  post_indices: IdentifierMap<u32>,
  pre_order: Vec<ModuleIdentifier>,
  post_order: Vec<ModuleIdentifier>,
  blocks: Vec<(AsyncDependenciesBlockId, ModuleIdentifier)>,
  processed: u32,
  processed_blocks: u32,
}

impl Traversal {
  fn walk(
    &mut self,
    splitter: &CodeSplitter,
    compilation: &Compilation,
    cache: &BatchModules,
    stack: &mut Vec<QueueAction>,
  ) {
    stack.push(QueueAction::ProcessBlock(self.root));
    while let Some(action) = stack.pop() {
      self.processed += 1;
      let item = match action {
        QueueAction::ProcessBlock(item) => item,
        QueueAction::AddAndEnterModule(item) => {
          // Availability is fixed for this walk and was checked when enqueuing.
          // A sibling may have reached the same module in the meantime.
          if !self.modules.insert(item.module) {
            continue;
          }
          self
            .pre_indices
            .insert(item.module, self.pre_order.len() as u32);
          self.pre_order.push(item.module);
          stack.push(QueueAction::LeaveModule(LeaveModule {
            module: item.module,
            chunk_group_info: item.chunk_group_info,
          }));
          ProcessBlock {
            module: item.module,
            block: item.module.into(),
            chunk: item.chunk,
            chunk_group_info: item.chunk_group_info,
          }
        }
        QueueAction::LeaveModule(item) => {
          self
            .post_indices
            .insert(item.module, self.post_order.len() as u32);
          self.post_order.push(item.module);
          continue;
        }
        _ => unreachable!("ordinary blocks cannot enqueue entry actions"),
      };
      self.processed_blocks += 1;
      if splitter.is_leaf_block(item.block) {
        continue;
      }
      let modules = cache.get(item.block, splitter, compilation);
      CodeSplitter::enqueue_block_modules(
        &item,
        &modules,
        &self.modules,
        &splitter.ordinal_by_module,
        &mut self.info,
        stack,
      );
      if let Some(blocks) = splitter.prepared_blocks_map.get(&item.block) {
        self
          .blocks
          .extend(blocks.iter().map(|block| (block.identifier(), item.module)));
      }
    }
  }
}

impl CodeSplitter {
  // A long chain of import() calls can yield multiple roots every round while
  // each DFS does almost no work. Look through synchronous connections only.
  // An uncached root (e.g. a newly merged runtime) has unknown cost.
  fn has_sync_work(&self, modules: &BlockModules, info: &ChunkGroupInfo) -> bool {
    if modules.len() >= PROBE_LIMIT {
      return true;
    }
    let available = |id: &ModuleIdentifier| {
      info
        .min_available_modules
        .contains(self.ordinal_by_module[id] as usize)
    };
    // Every push consumes at least one of the bounded probe steps.
    let mut seen = ArrayVec::<_, PROBE_LIMIT>::new();
    for (module, state, _) in modules {
      if !state.is_false() && !available(module) {
        seen.push(*module);
      }
    }
    let mut remaining = PROBE_LIMIT - modules.len();
    let mut cursor = 0;
    while cursor < seen.len() {
      let module = seen[cursor];
      cursor += 1;
      let Some(connections) = self.prepared_connection_map.get(&module) else {
        continue;
      };
      if connections.len() >= remaining {
        return true;
      }
      remaining -= connections.len();
      for connection in connections {
        if connection.block == DependenciesBlockIdentifier::Module(module)
          && !available(&connection.module)
          && !seen.contains(&connection.module)
        {
          seen.push(connection.module);
        }
      }
    }
    false
  }

  // Only take a contiguous run of first visits. A repeated group (including
  // non-adjacent named imports) must observe all earlier visits in queue order.
  fn plan_batch(&self, compilation: &Compilation) -> (usize, bool) {
    let artifact = &compilation.build_chunk_graph_artifact;
    let mut chunks = ArrayVec::<ChunkUkey, MAX_BATCH>::new();
    let mut batch = None;
    let mut substantial = 0;
    for action in self.queue.iter().rev().take(MAX_BATCH) {
      let QueueAction::ProcessBlock(item) = action else {
        break;
      };
      let info = self.chunk_group_info(&item.chunk_group_info);
      let (runtime, cached) = batch.get_or_insert_with(|| {
        let runtime = BlockRuntime(info.runtime.clone());
        let cached = self.block_modules_runtime_map.get(&runtime);
        (runtime, cached)
      });
      // Without async loading make_chunk_group may push inline work onto
      // the current DFS stack. A previous Out requires a connect refresh.
      if !info.chunk_loading
        || !info.async_chunks
        || !info.min_available_modules_init
        || info.resulting_available_modules.is_some()
        || !runtime.matches(&info.runtime)
      {
        break;
      }
      let group = artifact.chunk_group_by_ukey.expect_get(&info.chunk_group);
      let chunk = artifact.chunk_by_ukey.expect_get(&item.chunk);
      if group.kind.is_entrypoint()
        || group.chunks.as_slice() != [item.chunk]
        || chunk.groups().len() != 1
        || artifact
          .chunk_graph
          .get_number_of_chunk_modules(&item.chunk)
          != 0
        || !group.module_pre_order_indices.is_empty()
        || !group.module_post_order_indices.is_empty()
        || chunks.contains(&item.chunk)
      {
        break;
      }
      chunks.push(item.chunk);
      if substantial < MIN_BATCH
        && cached
          .and_then(|cache| cache.get(&item.block))
          .is_none_or(|modules| self.has_sync_work(modules, info))
      {
        substantial += 1;
      }
    }
    (chunks.len(), substantial >= MIN_BATCH)
  }

  pub(super) fn process_delayed_queue(&mut self, compilation: &mut Compilation) {
    if self.queue.len() < MIN_BATCH || rayon::current_num_threads() == 1 {
      return;
    }
    while self.queue.len() >= MIN_BATCH {
      let (len, parallel) = self.plan_batch(compilation);
      let stop = self.queue.len() - len.max(1);
      if !parallel {
        self.process_queue(compilation, stop);
        continue;
      }
      let mut jobs = Vec::with_capacity(len);
      for action in self.queue.drain(stop..).rev() {
        let QueueAction::ProcessBlock(root) = action else {
          unreachable!()
        };
        let info = self
          .chunk_group_infos
          .remove(&root.chunk_group_info)
          .expect("each job owns a distinct chunk group");
        let group = compilation
          .build_chunk_graph_artifact
          .chunk_group_by_ukey
          .expect_get_mut(&info.chunk_group);
        jobs.push(Traversal {
          root,
          info,
          modules: Default::default(),
          pre_indices: std::mem::take(&mut group.module_pre_order_indices),
          post_indices: std::mem::take(&mut group.module_post_order_indices),
          pre_order: Vec::new(),
          post_order: Vec::new(),
          blocks: Vec::new(),
          processed: 0,
          processed_blocks: 0,
        });
      }

      let runtime = BlockRuntime(jobs[0].info.runtime.clone());
      let cache = BatchModules {
        cached: self.block_modules_runtime_map.get(&runtime),
        runtime,
        missing: std::array::from_fn(|_| Mutex::default()),
      };
      // Nothing can propagate runtime or availability, create a group or
      // change chunk membership until every independent walk has joined.
      jobs.par_iter_mut().for_each_init(Vec::new, |stack, job| {
        job.walk(self, compilation, &cache, stack);
      });

      let BatchModules {
        runtime, missing, ..
      } = cache;
      let runtime_map = self.block_modules_runtime_map.entry(runtime).or_default();
      for shard in missing {
        runtime_map.extend(shard.into_inner());
      }
      self.commit_batch(jobs, compilation);
    }
  }

  fn commit_membership(&self, results: &mut [Traversal], graph: &mut ChunkGraph) {
    let edges = results.iter().map(|r| r.modules.len()).sum::<usize>();
    // Scanning all modules is only worthwhile when the batch has many more
    // edges than modules. Otherwise write just the sparse list of new edges.
    if edges >= 4096 && edges / 4 >= self.ordinal_by_module.len() {
      // Transpose up to 64 ordered chunks into one word per module. A module
      // has a single writer, and low bits are always the earlier DFS roots.
      let mut owners = vec![0u64; self.ordinal_by_module.len()];
      for (index, result) in results.iter().enumerate() {
        for module in &result.pre_order {
          owners[self.ordinal_by_module[module] as usize] |= 1 << index;
        }
      }
      let chunks: Vec<_> = results.iter().map(|r| r.root.chunk).collect();
      let mask = |id: &ModuleIdentifier| owners[self.ordinal_by_module[id] as usize];
      rayon::join(
        || {
          graph
            .chunk_graph_module_by_module_identifier
            .par_iter_mut()
            .for_each(|(id, module)| {
              let mut bits = mask(id);
              while bits != 0 {
                module.chunks.insert(chunks[bits.trailing_zeros() as usize]);
                bits &= bits - 1;
              }
            });
        },
        || {
          results
            .par_iter_mut()
            .enumerate()
            .for_each(|(index, result)| {
              let first = |id: &ModuleIdentifier| mask(id).trailing_zeros() as usize == index;
              result.pre_order.retain(first);
              result.post_order.retain(first);
            });
        },
      );
    } else {
      for result in results.iter() {
        for &module in &result.pre_order {
          graph
            .expect_chunk_graph_module_mut(module)
            .chunks
            .insert(result.root.chunk);
        }
      }
    }
    for result in results {
      graph
        .expect_chunk_graph_chunk_mut(result.root.chunk)
        .set_initial_modules(std::mem::take(&mut result.modules));
    }
  }

  fn commit_batch(&mut self, mut results: Vec<Traversal>, compilation: &mut Compilation) {
    self.commit_membership(
      &mut results,
      &mut compilation.build_chunk_graph_artifact.chunk_graph,
    );
    // Replay in queue order, regardless of the order in which workers finished.
    let mut events = Vec::new();
    for result in results {
      let id = result.info.ukey;
      self.stat_processed_queue_items += result.processed;
      self.stat_processed_blocks += result.processed_blocks;
      let artifact = &mut compilation.build_chunk_graph_artifact;
      let group = artifact
        .chunk_group_by_ukey
        .expect_get_mut(&result.info.chunk_group);
      group.next_pre_order_index = result.pre_indices.len() as u32;
      group.next_post_order_index = result.post_indices.len() as u32;
      group.module_pre_order_indices = result.pre_indices;
      group.module_post_order_indices = result.post_indices;
      self.chunk_group_infos.insert(id, result.info);
      let graph = compilation.get_module_graph_mut();
      for module in result.pre_order {
        let module = graph.module_graph_module_by_identifier_mut(&module);
        Self::assign_order_index(
          &mut module.pre_order_index,
          &mut self.next_free_module_pre_order_index,
        );
      }
      for module in result.post_order {
        let module = graph.module_graph_module_by_identifier_mut(&module);
        Self::assign_order_index(
          &mut module.post_order_index,
          &mut self.next_free_module_post_order_index,
        );
      }
      if !result.blocks.is_empty() {
        events.push((id, result.root.chunk, result.blocks));
      }
    }

    // All group state must be back in place before resolving names, workers
    // and back edges. The ordinary connect/merge queues run after this wave.
    for (id, chunk, blocks) in events {
      for (block, module) in blocks {
        self.make_chunk_group(block, module, id, chunk, compilation);
      }
    }
  }
}
