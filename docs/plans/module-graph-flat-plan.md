# Rspack ModuleGraph 扁平化改造执行方案

> 本文档为独立可执行方案，包含背景、精确的源码落点、数据结构设计与约束不变量、分步实施清单、验证命令，以及基于 `rspack-ecosystem-benchmark` 与仓内微基准的对比评测流程。

---

## 一、目标、范围与约束

### 1.1 背景与目标
当前 Rspack 的 `ModuleGraph` 中，`DependencyId` 与 `ModuleGraphConnectionId` 已完成向稠密 `u32` 下标 + `PagedSlots` / `DenseIdOverlayMap` 的扁平化迁移，但仍存在两处核心结构性开销：
1. `ModuleIdentifier`（`Ustr`）仍是 `ModuleGraphData::{modules, module_graph_modules}` 及高频伴随表（`ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`、遍历 `visited` 集合等）中的哈希表键；
2. `ModuleGraphModule` 为每个模块单独堆分配两个 `FxHashSet<ModuleGraphConnectionId>`（`outgoing_connections` / `incoming_connections`），造成大量碎堆分配与遍历指针跳转。

**本阶段目标**：在不改变 `make` 并发模型与对外插件 / JS Binding API 语义的前提下，完成以下扁平化改造（**零新增第三方 crate 依赖**，`parking_lot` 与 `smallvec` 已在 `crates/rspack_core/Cargo.toml` 中）：
- 引入 `ModuleIdx(u32)` 与 `ModuleIndexTable`（主编译管线稳定编号 + `ModuleExecutor` 独立临时分配器）；
- 扁平化 `ModuleGraphData` 节点表与 `ModuleGraphConnection` 目标索引；
- 去除 `ModuleGraphModule` 的 `FxHashSet` 邻接表，并在 `finish_module_graph_pass` 后构建冻结态双向 CSR（配 Seal Overlay 回退）；
- 同步扁平化 `ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`，并将 4 个最热 Seal 遍历 Pass 切入 `ModuleIdx` + CSR + `ModuleBitSet` 内层循环；
- 为持久化缓存增加冷启动容量预分配 hint（不持久化 `ModuleIdx` 本身）。

### 1.2 非目标（本阶段不做）
- 不改造 `make` 阶段 `TaskLoop` 的 Tokio 并发模型或引入无锁并发建图；
- 不破坏现有对外 `&ModuleIdentifier` 公开方法签名及 `rspack_binding_api` 行为；
- 不将 `ModuleIdx` 写入持久化缓存文件。

### 1.3 仓库开发约束
- **依赖与反射约束**：`PagedSlots` 中的定长数组类型必须使用整数字面量（如 `[Option<V>; 1024]`），不可在类型位置使用 `const` 常量名（参见 `crates/rspack_core/src/module_graph/rollback/paged_slots.rs:5` 关于 `allocative` 反射符号冲突的说明）。
- **测试规范**（见 `AGENTS.md`）：不在普通源码改动中新增散落的 crate 内联 `#[test]` 单元测试，优先复用现有 Rust 测试套件与 `tests/rspack-test/` 集成用例；仅在必要时沿用 `rollback/` 现有数据结构测试模式。
- **构建后再测**：修改 Rust 代码后，运行 JS 测试前必须先 `pnpm run build:binding:dev`（或 `pnpm run build:cli:dev`）；运行性能基准前必须先 `pnpm run build:cli:release`。

---

## 二、数据结构与架构设计

### 2.1 `ModuleIdx(u32)` 与 `ModuleIndexTable`

- **新建文件**：`crates/rspack_core/src/module_graph/module_index.rs`（在 `crates/rspack_core/src/module_graph/mod.rs` 导出并 re-export）

```rust
use std::sync::Arc;
use parking_lot::RwLock;
use rspack_collections::IdentifierMap;
use crate::ModuleIdentifier;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleIdx(pub u32);

impl From<u32> for ModuleIdx {
  #[inline]
  fn from(value: u32) -> Self {
    Self(value)
  }
}

impl std::ops::Deref for ModuleIdx {
  type Target = u32;
  #[inline]
  fn deref(&self) -> &Self::Target {
    &self.0
  }
}

#[derive(Debug, Default)]
pub struct ModuleIndexTable {
  id_to_idx: IdentifierMap<ModuleIdx>,
  idx_to_id: Vec<ModuleIdentifier>,
  /// 记录 checkpoint 时的 idx_to_id.len()，用于 reset() 回滚 Seal 期临时新增的 ConcatenatedModule
  checkpoint_len: Option<usize>,
}

impl ModuleIndexTable {
  pub fn with_capacity(capacity: usize) -> Self {
    Self {
      id_to_idx: IdentifierMap::with_capacity_and_hasher(capacity, Default::default()),
      idx_to_id: Vec::with_capacity(capacity),
      checkpoint_len: None,
    }
  }

  pub fn intern(&mut self, id: ModuleIdentifier) -> (ModuleIdx, bool) {
    if let Some(&idx) = self.id_to_idx.get(&id) {
      return (idx, false);
    }
    let idx = ModuleIdx(
      u32::try_from(self.idx_to_id.len()).expect("too many modules in ModuleIndexTable"),
    );
    self.idx_to_id.push(id);
    self.id_to_idx.insert(id, idx);
    (idx, true)
  }

  #[inline]
  pub fn get_idx(&self, id: &ModuleIdentifier) -> Option<ModuleIdx> {
    self.id_to_idx.get(id).copied()
  }

  #[inline]
  pub fn get_id(&self, idx: ModuleIdx) -> ModuleIdentifier {
    self.idx_to_id[idx.0 as usize]
  }

  #[inline]
  pub fn len(&self) -> usize {
    self.idx_to_id.len()
  }

  #[inline]
  pub fn is_empty(&self) -> bool {
    self.idx_to_id.is_empty()
  }

  pub fn checkpoint(&mut self) {
    debug_assert!(self.checkpoint_len.is_none());
    self.checkpoint_len = Some(self.idx_to_id.len());
  }

  /// 回滚 Seal 阶段新增的临时模块（如 ConcatenatedModule），保留 make 阶段模块的稳定编号
  pub fn reset(&mut self) {
    if let Some(len) = self.checkpoint_len.take() {
      for id in self.idx_to_id.drain(len..) {
        self.id_to_idx.remove(&id);
      }
    }
  }
}

pub type SharedModuleIndexTable = Arc<RwLock<ModuleIndexTable>>;
```

#### 关键生命周期与隔离不变量
1. **为什么使用 `SharedModuleIndexTable` (`Arc<RwLock<ModuleIndexTable>>`)**：
   - 多个外部兼容 API 不传入 `&ModuleGraph`（例如 `ExportsInfoArtifact::get_exports_info(&self, &ModuleIdentifier)`、`ModuleGraph::is_async(&AsyncModulesArtifact, &ModuleIdentifier)`）。
   - 让同一编译图下的 `ModuleGraph`、`ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact` 共享同一个 `SharedModuleIndexTable` 句柄：
     - 外部 `&ModuleIdentifier` 兼容路径通过共享句柄查 `get_idx`，保持 API 100% 兼容；
     - 内部热路径直接传 `ModuleIdx`，**完全不访问 `ModuleIndexTable`，零锁、零哈希**。
2. **主编译管线（跨增量 rebuild 稳定）**：
   - 在 `Compilation::new`（`crates/rspack_core/src/compilation/mod.rs`）创建一份 `SharedModuleIndexTable`，同时注入 `build_module_graph_artifact.module_graph`、`exports_info_artifact`、`async_modules_artifact`、`imported_by_defer_modules_artifact`。
   - 增量 rebuild 时，`IncrementalArtifacts::recover`（`crates/rspack_core/src/artifacts/incremental_artifacts.rs`）会恢复 `build_module_graph_artifact` 与 `exports_info_artifact`；确保恢复后的 `async_modules_artifact` 与 `imported_by_defer_modules_artifact`（以及未启用对应 pass 恢复时的新建实例）绑定到同一份 `SharedModuleIndexTable`。
   - `ModuleGraph::checkpoint()` 与 `ModuleGraph::reset()` 同步调用 `module_index_table.write().checkpoint()` / `.reset()`：
     - `make` 期模块（`repair/add.rs:135`）在 `Compiler` 生命周期内编号永久稳定；
     - Seal 期 `ModuleConcatenationPlugin`（`crates/rspack_plugin_javascript/src/plugin/module_concatenation_plugin.rs:2121`）新增的临时 `ConcatenatedModule` 在下次 `reset()` 时被截断回收，防止 watch 模式编号表无限增长。
3. **`ModuleExecutor` 独立临时分配器**：
   - `ModuleExecutor`（`crates/rspack_core/src/compilation/build_module_graph/module_executor/mod.rs:61-75`）独立持有 `make_artifact: StealCell<BuildModuleGraphArtifact>` 与 `exports_info_artifact: StealCell<ExportsInfoArtifact>`。
   - 在 `ModuleExecutor::default()` 中为其新建一份独立的 `SharedModuleIndexTable` 并共享给它的 `make_artifact` 与 `exports_info_artifact`，与主 `Compiler` 编号空间 100% 隔离。
4. **持久化缓存容量提示（绝不持久化 `ModuleIdx`）**：
   - 涉及文件：`crates/rspack_core/src/compiler/mod.rs`（`struct Meta` 第 36 行、`store_cache_metadata` 第 244 行、`build_inner` 第 277 行）。
   - 扩展 `Meta`：
     ```rust
     #[cacheable]
     #[derive(Debug)]
     struct Meta {
       pub max_dependency_id: u32,
       pub last_module_count: u32,
       pub last_connection_count: u32,
     }
     ```
   - 写入时记录当前活跃模块数与连接数（来自 `self.compilation.get_module_graph()`）；读取时做安全上限 clamp（例如 `last_module_count.min(1_000_000)`、`last_connection_count.min(4_000_000)`），在首次冷构建初始化 `ModuleIndexTable` 与 `PagedSlots` 时预分配容量，避免坏缓存导致 OOM。

---

### 2.2 扩展 `PagedSlots` / `DenseIdOverlayMap` 与新增容器

涉及文件：
- `crates/rspack_core/src/module_graph/rollback/paged_slots.rs`
- `crates/rspack_core/src/module_graph/rollback/dense_id_overlay_map.rs`
- `crates/rspack_core/src/module_graph/rollback/dense_id_rollback_map.rs`（新建）
- `crates/rspack_core/src/module_graph/rollback/mod.rs`（导出新模块）
- `crates/rspack_core/src/module_graph/module_bitset.rs`（新建）

具体改动：
1. **`PagedSlots<V>`**：
   - 新增 `pub fn with_flat_capacity(cap: usize) -> Self`：预分配 `flat: Vec::with_capacity(cap.next_multiple_of(PAGE_SIZE))`（注意保持 `flat.len() == 0` 仅预留 capacity，不预先填 `None` 避免误触发 `demote_flat`）。
   - 新增 `pub fn live_len(&self) -> usize { self.flat_live + self.paged_live }`。
   - 新增 `pub fn iter_mut(&mut self) -> impl Iterator<Item = (usize, &mut V)>`。
   - 新增并行迭代方法 `pub fn par_iter(&self) -> impl ParallelIterator<Item = (usize, &V)>`（`V: Sync`）与 `pub fn par_iter_mut(&mut self) -> impl ParallelIterator<Item = (usize, &mut V)>`（`V: Send`），组合 `self.flat.par_iter()` 与 `self.pages.par_iter()`。
   - 新增 `pub fn clone_all(&self) -> Self where V: Clone`（供 `DenseIdOverlayMap` 批量写入路径按需使用）。
2. **`DenseIdOverlayMap<K, V>`**：
   - 新增 `pub fn with_flat_capacity(cap: usize) -> Self`。
   - 新增 `pub fn len(&self) -> usize`（无 overlay 时直接返回 `base.live_len()`；有 overlay 时按合并视图计数）。
   - 新增 `pub fn iter(&self) -> impl Iterator<Item = (K, &V)>`（`K: From<u32>`）：无 overlay 直接走 `base.iter()`；有 overlay 时合并输出（overlay 的 `Value` 覆盖 base，`Tombstone` 屏蔽 base）。
   - 新增 `pub fn has_checkpoint(&self) -> bool { self.checkpointed }`。
   - 新增 `pub fn par_iter_mut(&mut self) -> impl ParallelIterator<Item = (K, &mut V)>`（`K: From<u32> + Send`, `V: Clone + Send + Sync`）：
     - 若 `!self.checkpointed`：直接返回 `self.base.par_iter_mut()`；
     - 若 `self.checkpointed`：先将所有未进入 overlay 的 `base` 存活项物化到 `overlay`（仅在全表写入如 `reset_all_exports_info_used` 时触发），再对 `overlay` 中 `OverlayValue::Value` 做 `par_iter_mut()`。
3. **`DenseIdRollbackMap<K, V>`**（`dense_id_rollback_map.rs`）：
   - 约束：`K: Deref<Target = u32> + From<u32> + Copy + Debug`。
   - 结构：
     ```rust
     pub struct DenseIdRollbackMap<K, V> {
       slots: PagedSlots<V>,
       undo_stack: Vec<Action<K, V>>,
       checkpoint: Option<usize>,
     }
     ```
   - 提供与 `RollbackMap` 对齐的接口：`with_flat_capacity`、`insert`、`remove`、`get`、`get_mut`、`len`、`iter`、`par_iter`、`par_iter_mut`、`checkpoint`、`reset`、`stats`。
4. **`ModuleBitSet`**（`module_bitset.rs`）：
   - 结构：`pub struct ModuleBitSet { words: Vec<u64>, len: usize }`。
   - 方法：`with_capacity_bits(bits: usize)`、`insert(idx: ModuleIdx) -> bool`、`remove(idx: ModuleIdx) -> bool`、`contains(idx: ModuleIdx) -> bool`、`clear()`、`len()`、`is_empty()`、`iter_ones(&self) -> impl Iterator<Item = ModuleIdx> + '_`。

---

### 2.3 扁平化 `ModuleGraphData`、`ModuleGraphModule` 与 `ModuleGraphConnection`

涉及文件：
- `crates/rspack_core/src/module_graph/mod.rs`
- `crates/rspack_core/src/module_graph/module.rs`
- `crates/rspack_core/src/module_graph/connection.rs`
- `crates/rspack_core/src/module_graph/internal.rs`

#### 结构体改造清单

| 组件 / 字段 | 现状 | 扁平化后 | 说明 |
| --- | --- | --- | --- |
| `ModuleGraphData::module_index_table` | 无 | `SharedModuleIndexTable` | 统一维护 `ModuleIdentifier <-> ModuleIdx` |
| `ModuleGraphData::modules` | `RollbackMap<ModuleIdentifier, ModuleRef, ...>` | `DenseIdRollbackMap<ModuleIdx, ModuleRef>` | 干掉哈希表，按 `ModuleIdx` O(1) 访问 |
| `ModuleGraphData::module_graph_modules` | `OverlayMap<ModuleIdentifier, ModuleGraphModule, ...>` | `DenseIdOverlayMap<ModuleIdx, ModuleGraphModule>` | 复用稠密 Overlay，消除双层哈希 |
| `ModuleGraphConnection` | 仅存 `module_identifier` / `original_module_identifier` | 增加 `module_idx: ModuleIdx`、`original_module_idx: Option<ModuleIdx>` | 图遍历直接按 `ModuleIdx` 跳转，无需查表；所有修改 `module_identifier` 或 `original_module_identifier` 的方法必须同步更新 `*_idx` |
| `ModuleGraphModule` 邻接表 | `FxHashSet<ModuleGraphConnectionId>` × 2 | `SmallVec<[ModuleGraphConnectionId; 4]>` × 2（`make` 期与 Seal overlay 写入）+ 冻结态 `FrozenAdjacencyCsr` | 消除 `2 * N` 个堆哈希表；注意处理极少数高入度模块（如 `react`）插入去重/删除性能（见下） |
| `ModuleGraphData::frozen_adjacency` | 无 | `Option<FrozenAdjacencyCsr>` | 在 `finish_module_graph_pass` 后**无条件**构建，`reset()` 时清空 |
| `dependencies` / `connections` / `dependency_id_to_*` | 已有 `PagedSlots` / `DenseIdOverlayMap` | 保留不变，接入 `Meta` 预分配 | 与 `ModuleIdx` 统一 |

#### 邻接表与 `FrozenAdjacencyCsr` 关键细节
1. **`make` 期邻接表去重与删除**：
   - `ModuleGraphConnectionId` 由 `next_connection_id()` 单调递增分配，每次新建连接 ID 唯一，因此 `add_outgoing_connection` / `add_incoming_connection` 在 `make` 期不会有重复插入（可用 `debug_assert!` 或按需保护；`remove_*_connection` 使用 `swap_remove`）。
   - 如果极个别高频模块在 `cutout` / `revoke_module` 中需要大量 `remove_incoming_connection`，可采用 `enum CompactConnectionSet { Small(SmallVec<[ModuleGraphConnectionId; 4]>), Large(FxHashSet<ModuleGraphConnectionId>) }`（阈值例如 `> 32` 时升级为 `FxHashSet`），兼顾 95%+ 常规模块的零堆分配与超热门节点的 O(1) 删改！
2. **冻结态双向 CSR 结构**：
   ```rust
   #[derive(Debug, Default)]
   pub struct FrozenAdjacencyCsr {
     pub out_offsets: Vec<u32>,                    // len = module_count + 1
     pub out_edges: Vec<ModuleGraphConnectionId>,  // 节点 u 的出边: out_edges[out_offsets[u]..out_offsets[u + 1]]
     pub in_offsets: Vec<u32>,                     // len = module_count + 1
     pub in_edges: Vec<ModuleGraphConnectionId>,   // 节点 u 的入边: in_edges[in_offsets[u]..in_offsets[u + 1]]
     /// Seal 期发生过邻接表增删的少量节点，读取时回退到 module_graph_modules 的 overlay
     pub modified_out: ModuleBitSet,
     pub modified_in: ModuleBitSet,
   }
   ```
3. **CSR 冻结时机（关键避坑点）**：
   - 现有 `module_graph.checkpoint()` 在 `crates/rspack_core/src/compilation/build_module_graph/pass.rs:96-104` 仅在 `IncrementalPasses::BUILD_MODULE_GRAPH` 开启时执行。
   - **`module_graph.freeze_adjacency()` 必须在 `run_build_module_graph_phase` 的 `finish_module_graph_pass(compilation).await?` 之后无条件调用**（无论是否启用 incremental），确保生产冷构建同样享受 CSR 收益！
   - 构建过程：按 `module_index_table.len()` 一次前缀和统计 `out_offsets` / `in_offsets`，填充 `out_edges` / `in_edges`，并对每个节点的边切片按 `ModuleGraphConnectionId`（即确定性创建顺序）排序，确保遍历确定性。
   - 在 `ModuleGraph::reset()` 时置 `self.inner.frozen_adjacency = None`。
4. **必须同步更新 `ModuleIdx` 与 CSR 脏标记的全部图修改入口**（逐一检查，不可遗漏）：
   - `ModuleGraph::add_module_graph_module`（`module_graph/mod.rs:468`）：`intern(module_identifier)`；若 `frozen_adjacency.is_some()` 则标记 `modified_out` / `modified_in`（Seal 期 `ConcatenatedModule`）。
   - `ModuleGraph::add_module`（`module_graph/mod.rs:602`）：按 `intern(module.identifier())` 写入 `modules`。
   - `ModuleGraph::set_resolved_module`（`module_graph/mod.rs:768`）：写入 `ModuleGraphConnection` 的 `module_idx` 与 `original_module_idx`；若冻结态下被调用则标脏。
   - `ModuleGraph::do_update_module`（`module_graph/mod.rs:1128`，`SideEffectsFlagPlugin` 调用）：同步更新 `connection.module_idx`，并对旧/新目标节点标 `modified_in`。
   - `ModuleGraph::move_module_connections`（`module_graph/mod.rs:512`）：同步更新 `original_module_idx` / `module_idx`，并对 `old_module`、`new_module` 标 `modified_out` / `modified_in`。
   - `ModuleGraph::batch_copy_connections`（`module_graph/mod.rs:923`，`ModuleConcatenationPlugin` 调用）：更新拷贝连接的 `original_module_idx`，标 `origin` 的 `modified_out` 与各目标的 `modified_in`。
   - `ModuleGraph::batch_set_connections_original_module`（`module_graph/mod.rs:1206`）：同步更新 `original_module_idx`。
   - `ModuleGraph::batch_set_connections_module`（`module_graph/mod.rs:1218`）：同步更新 `module_idx`。
   - `ModuleGraph::batch_add_connections`（`module_graph/mod.rs:1230`）：对非空 `outgoings` 标 `modified_out`，对非空 `incomings` 标 `modified_in`。
   - `ModuleGraph::batch_remove_connections`（`module_graph/mod.rs:1254`）：同上标脏。
   - `ModuleGraph::revoke_dependency` / `revoke_module`（`module_graph/mod.rs:369, 430`）：发生在 `make` / `cutout` 阶段（此时 `frozen_adjacency` 已为 `None`），通过 `get_idx` 查槽并移除。
5. **内部高速接口与对外兼容接口**：
   - 保留全部现有 `&ModuleIdentifier` 方法（如 `module_by_identifier`、`module_graph_module_by_identifier`、`get_outgoing_connections`、`get_incoming_connections`、`modules()` 等），内部查一次 `module_idx(id)` 转发到 `*_by_idx`。
   - 新增内部高速接口：
     - `module_idx(&self, id: &ModuleIdentifier) -> Option<ModuleIdx>`
     - `module_id_by_idx(&self, idx: ModuleIdx) -> ModuleIdentifier`
     - `module_count_upper_bound(&self) -> usize`
     - `module_by_idx(&self, idx: ModuleIdx) -> Option<&ModuleRef>`
     - `module_graph_module_by_idx(&self, idx: ModuleIdx) -> Option<&ModuleGraphModule>`
     - `outgoing_connection_ids_by_idx(&self, idx: ModuleIdx) -> ConnectionIdSliceOrIter<'_>`（未标脏节点直接返回 `&[ModuleGraphConnectionId]` CSR 切片，零分配）
     - `incoming_connection_ids_by_idx(&self, idx: ModuleIdx) -> ConnectionIdSliceOrIter<'_>`
     - `get_outgoing_connections_by_idx(&self, idx: ModuleIdx)` / `get_incoming_connections_by_idx(&self, idx: ModuleIdx)`
6. **存储统计扩展**：
   - 更新 `ModuleGraph::dense_storage_stats()`（`crates/rspack_core/src/module_graph/mod.rs:216`）与 `xtask/benchmark/examples/module_graph_rebuild_memory.rs`，将 `modules`、`module_graph_modules`、`frozen_adjacency` 纳入内存报表。

---

### 2.4 扁平化高频伴随 Artifact

#### 1. `ExportsInfoArtifact`（`crates/rspack_core/src/artifacts/exports_info_artifact.rs`）
- **前置修复：`ExportsInfo(u32)` 从全局静态自增改为 per-Artifact 0-based 分配**：
  - 现状：`crates/rspack_core/src/exports/exports_info.rs:11-16` 使用全局 `NEXT_EXPORTS_INFO_UKEY: AtomicU32`。若直接放入 `PagedSlots`，多 `Compiler` 或多次测试后 ID 起点极大，会退化为稀疏分页。
  - 改造：
    1. 为 `ExportsInfo(u32)` 实现 `From<u32>` 与 `Deref<Target = u32>`；
    2. 在 `ExportsInfoArtifact` 内新增 `next_exports_info_id: u32`（或 `DenseIdOverlayMap::next_index()`），提供 `pub fn alloc_exports_info(&mut self) -> ExportsInfoData`（创建 `ExportsInfoData::new(id)`）；
    3. 全仓仅 2 处调用 `ExportsInfoData::default()`：
       - `crates/rspack_core/src/artifacts/exports_info_artifact.rs:34`（`new_exports_info`）
       - `crates/rspack_plugin_javascript/src/plugin/flag_dependency_exports_plugin.rs:704`（该处已持有 `&mut ExportsInfoArtifact`，直接改为 `exports_info_artifact.alloc_exports_info()`）。
    4. 同样处理 `checkpoint()` / `reset()`：因为 `ExportsInfoArtifact::checkpoint()` 在 `crates/rspack_core/src/compilation/finish_modules/mod.rs:30` 调用，后续 `FlagDependencyUsagePlugin` 创建的新 `ExportsInfo` 落在 overlay 中，`reset()` 时 `DenseIdOverlayMap::next_index()` 自动回退到 base 边界。
- **存储扁平化**：
  - `module_index_table: SharedModuleIndexTable`
  - `module_exports_info: PagedSlots<ExportsInfo>`（按 `ModuleIdx` 索引）
  - `exports_info_map: DenseIdOverlayMap<ExportsInfo, ExportsInfoData>`（替代 `RollbackAtomMap<ExportsInfo, ExportsInfoData>`，在 dev 模式下完全消除 `checkpoint()` 时的全量 `HashMap::clone()`；在 prod 模式 `FlagDependencyUsagePlugin` 调用 `reset_all_exports_info_used()` 时走 `DenseIdOverlayMap::par_iter_mut()`）。
- **新增高速接口**：
  - `get_exports_info_by_idx(&self, idx: ModuleIdx) -> ExportsInfo`
  - `get_exports_info_optional_by_idx(&self, idx: ModuleIdx) -> Option<ExportsInfo>`
  - `get_exports_info_data_by_idx(&self, idx: ModuleIdx) -> &ExportsInfoData`
  - `get_exports_info_data_mut_by_idx(&mut self, idx: ModuleIdx) -> &mut ExportsInfoData`
  - `set_exports_info_by_idx(&mut self, idx: ModuleIdx, exports_info: ExportsInfo)`
  - 保留原有 `&ModuleIdentifier` 接口（通过 `self.module_index_table` 查 `ModuleIdx` 转发）。

#### 2. `AsyncModulesArtifact` 与 `ImportedByDeferModulesArtifact`
- 涉及文件：
  - `crates/rspack_core/src/artifacts/async_modules_artifact.rs`
  - `crates/rspack_core/src/artifacts/imported_by_defer_modules_artifact.rs`
- 改造：
  - 内部由 `IdentifierSet` 改为 `{ bits: ModuleBitSet, module_index_table: SharedModuleIndexTable }`；
  - 暴露零开销 `contains_idx(ModuleIdx)`、`insert_idx(ModuleIdx)`、`remove_idx(ModuleIdx)`、`iter_idx()`；
  - 提供 `contains(&ModuleIdentifier)`、`insert(ModuleIdentifier)`、`remove(&ModuleIdentifier)`、`iter() -> impl Iterator<Item = ModuleIdentifier>`（注：移除对 `Deref<Target = IdentifierSet>` 的直接暴露，按编译错误逐一将少量调用点迁移到方法调用，调用面很小，集中在 `infer_async_modules_plugin.rs`、`imported_by_defer_modules_plugin.rs`、`concatenated_module.rs`、`module_graph/mod.rs`）。
  - 在 `ModuleGraph` 新增 `is_async_by_idx` / `set_async_by_idx` / `is_deferred_by_idx`。

---

### 2.5 4 个热点 Seal Pass 切入 `ModuleIdx` + CSR + `ModuleBitSet`

1. **`FlagDependencyExportsPlugin`**（`crates/rspack_plugin_javascript/src/plugin/flag_dependency_exports_plugin.rs`）：
   - `visited` / 待处理队列从 `IdentifierSet` / `VecDeque<ModuleIdentifier>` 改为 `ModuleBitSet` / `VecDeque<ModuleIdx>`；
   - 出边遍历直调 `module_graph.get_outgoing_connections_by_idx(idx)`，通过 `conn.module_idx` 跳转；
   - `ExportsInfo` 查找直调 `exports_info_artifact.get_exports_info_data_by_idx(idx)`；
   - 第 704 行改用 `exports_info_artifact.alloc_exports_info()`。
2. **`FlagDependencyUsagePlugin`**（`crates/rspack_plugin_javascript/src/plugin/flag_dependency_usage_plugin.rs`）：
   - BFS 队列与队列去重表切为 `ModuleIdx` + `ModuleBitSet` / `Vec<Option<RuntimeSpec>>`（按 `ModuleIdx` 索引）；
   - 出边遍历与 `ExportsInfo` 读写全走 `*_by_idx`。
3. **`BuildChunkGraph` / `CodeSplitter`**（`crates/rspack_core/src/compilation/build_chunk_graph/code_splitter.rs`、`crates/rspack_core/src/compilation/build_chunk_graph/mod.rs`）：
   - `assign_depths` 与模块顺序遍历（`pre_order_index` / `post_order_index` / `depth`）的内层 `visited` 与出边遍历改用 `ModuleIdx` + `ModuleBitSet` + CSR 切片。
4. **`ModuleConcatenationPlugin`**（`crates/rspack_plugin_javascript/src/plugin/module_concatenation_plugin.rs`）：
   - 入边/出边遍历改走 `get_incoming_connections_by_idx` / `get_outgoing_connections_by_idx`；
   - 候选模块集合、bailout 检查、`AsyncModules` / `ExportsInfo` 查询改走 `ModuleIdx` + `ModuleBitSet`。

---

## 三、分步实施顺序与阶段验证

建议按以下 4 个阶段提交（每阶段保持全量可编译、可测试）：

### Step 1：基础设施与容量提示
1. 新增 `crates/rspack_core/src/module_graph/module_index.rs`（`ModuleIdx`、`ModuleIndexTable`、`SharedModuleIndexTable`）。
2. 新增 `crates/rspack_core/src/module_graph/module_bitset.rs`（`ModuleBitSet`）。
3. 扩展 `PagedSlots`（`with_flat_capacity`、`live_len`、`iter_mut`、`par_iter`、`par_iter_mut`、`clone_all`）与 `DenseIdOverlayMap`（`with_flat_capacity`、`len`、`iter`、`has_checkpoint`、`par_iter_mut`）。
4. 新增 `crates/rspack_core/src/module_graph/rollback/dense_id_rollback_map.rs`（`DenseIdRollbackMap`）。
5. 接入主 `Compilation` 与 `ModuleExecutor` 各自的独立 `SharedModuleIndexTable`（确保 `IncrementalArtifacts::recover` 跨 rebuild 保持一致）。
6. 扩展 `crates/rspack_core/src/compiler/mod.rs` 的 `Meta`，持久化 `last_module_count` 与 `last_connection_count`（读取时 clamp）。
- **验证**：`cargo check --workspace` 与 `pnpm run test:rs`。

### Step 2：扁平化 `ModuleGraph` 节点表与连接索引
1. 将 `ModuleGraphData::{modules, module_graph_modules}` 分别切换为 `DenseIdRollbackMap<ModuleIdx, ModuleRef>` 与 `DenseIdOverlayMap<ModuleIdx, ModuleGraphModule>`。
2. 为 `ModuleGraphConnection` 增加 `module_idx`、`original_module_idx`，同步更新第 2.3 节列出的全部图写入/重定向方法。
3. 在 `ModuleGraph::checkpoint()` / `reset()` 同步调用 `module_index_table` 的 `checkpoint()` / `reset()`。
4. 暴露 `*_by_idx` 内部高速接口，保持 `&ModuleIdentifier` 外部接口兼容。
5. 更新 `ModuleGraph::dense_storage_stats()` 与 `xtask/benchmark/examples/module_graph_rebuild_memory.rs`。
- **验证**：
  ```bash
  pnpm run test:rs
  pnpm run build:binding:dev
  pnpm --dir tests/rspack-test run test:base
  ```

### Step 3：扁平化邻接表（双向 CSR）与伴随 Artifact
1. 将 `ModuleGraphModule` 的 `outgoing_connections` / `incoming_connections` 从 `FxHashSet` 替换为紧凑集合（小度数内联 `SmallVec<[ModuleGraphConnectionId; 4]>`，大度数按需升级 `FxHashSet`）。
2. 实现 `FrozenAdjacencyCsr`，在 `crates/rspack_core/src/compilation/build_module_graph/pass.rs` 的 `finish_module_graph_pass` 之后**无条件**调用 `module_graph.freeze_adjacency()`；在所有 Seal 图修改入口正确置位 `modified_out` / `modified_in`；在 `ModuleGraph::reset()` 清空 CSR。
3. 将 `ExportsInfo` 改为 per-Artifact 0-based 分配并实现 `Deref<Target = u32>`，扁平化 `ExportsInfoArtifact`（`PagedSlots<ExportsInfo>` + `DenseIdOverlayMap<ExportsInfo, ExportsInfoData>`）。
4. 扁平化 `AsyncModulesArtifact` 与 `ImportedByDeferModulesArtifact` 为 `ModuleBitSet`。
- **验证**：
  ```bash
  pnpm run test:rs
  pnpm run build:binding:dev
  pnpm --dir tests/rspack-test run test:base
  pnpm run test:hot
  pnpm --dir tests/rspack-test run test -t "cacheCases"
  ```

### Step 4：4 个热点 Pass 切入 `ModuleIdx` 内层循环
1. 按第 2.5 节依次改造：
   - `FlagDependencyExportsPlugin`
   - `FlagDependencyUsagePlugin`
   - `BuildChunkGraph` / `CodeSplitter`
   - `ModuleConcatenationPlugin`
2. 全面验证：
   ```bash
   cargo fmt --all --check
   pnpm run lint:rs
   pnpm run test:rs
   pnpm run build:cli:dev
   pnpm --dir tests/rspack-test run test:base
   pnpm run test:hot
   pnpm --dir tests/rspack-test run test -t "cacheCases"
   ```
3. **确定性检查**：对同一生产配置连续执行 5 次冷构建，校验产物内容与 chunk/asset hash 100% 字节级一致。

---

## 四、Benchmark 评测方案

### 4.1 端到端基准：`rspack-ecosystem-benchmark`

#### 1. 准备基准仓库
```bash
git clone https://github.com/web-infra-dev/rspack-ecosystem-benchmark.git
cd rspack-ecosystem-benchmark
pnpm install
```

#### 2. 构建 Base 与优化分支的 Release 产物
使用完全相同的 release profile 分别构建两个工作树（切勿混用 dev 与 release）：
```bash
# 1) Base 分支（如 main 或改造前基线 commit）
cd <base-rspack-dir>
pnpm run build:cli:release

# 2) Flat 优化分支（perf/module-graph-flat）
cd <flat-rspack-dir>
pnpm run build:cli:release
```

#### 3. 选取核心 Jobs
覆盖高模块密度（放大图存储与遍历）、真实复杂应用（Tree-shaking / Scope Hoisting / CSS）及增量 HMR（验证 `ModuleIndexTable` 跨 rebuild 复用与 `DenseIdOverlayMap::reset()`）：
- `10000_development-mode`
- `10000_production-mode`
- `10000_development-mode_hmr`
- `arco-pro_development-mode`
- `arco-pro_production-mode`
- `rome_development-mode`
- `rome_production-mode`

#### 4. 同机运行 Base vs Flat 对比
```bash
cd <rspack-ecosystem-benchmark-dir>

# 1) 运行 Base 并归档结果
rm -rf output output-base output-flat
RSPACK_DIR=<base-rspack-dir> node bin/cli.js bench \
  --job 10000_development-mode \
  --job 10000_production-mode \
  --job 10000_development-mode_hmr \
  --job arco-pro_development-mode \
  --job arco-pro_production-mode \
  --job rome_development-mode \
  --job rome_production-mode
cp -r output output-base

# 2) 运行 Flat 优化分支并归档结果
rm -rf output
RSPACK_DIR=<flat-rspack-dir> node bin/cli.js bench \
  --job 10000_development-mode \
  --job 10000_production-mode \
  --job 10000_development-mode_hmr \
  --job arco-pro_development-mode \
  --job arco-pro_production-mode \
  --job rome_development-mode \
  --job rome_production-mode
cp -r output output-flat

# 3) 可选：与远端最新基线对比（同机精确对比请直接 diff output-base 与 output-flat 的 JSON）
node bin/cli.js compare --base latest --current current
```
> 建议在空闲环境每个 job 连续跑 3 轮取中位数，优先直接对比同机的 `output-base` 与 `output-flat` JSON 指标，消除远端机器噪声。

### 4.2 仓内微基准与内存验证（交叉定位单 Pass 与内存收益）

1. **准备 fixtures 与构建微基准**：
   ```bash
   pnpm run bench:prepare
   pnpm run build:bench:main
   ```
2. **针对性单 Pass / 图操作微基准**（若本机已安装 `codspeed` / `cargo-codspeed`）：
   ```bash
   pnpm run bench:rust:local -- module_graph_api
   pnpm run bench:rust:local -- flag_dependency_exports
   pnpm run bench:rust:local -- flag_dependency_usage
   pnpm run bench:rust:local -- build_chunk_graph
   pnpm run bench:rust:local -- create_concatenate_module
   pnpm run bench:rust:local -- persistent_cache_restore
   ```
   对应源码：
   - `xtask/benchmark/cases/module_graph_api.rs`
   - `xtask/benchmark/stages/flag_dependency_exports.rs`
   - `xtask/benchmark/stages/flag_dependency_usage.rs`
   - `xtask/benchmark/cases/build_chunk_graph.rs`
   - `xtask/benchmark/stages/create_concatenate_module.rs`
   - `xtask/benchmark/cases/persistent_cache_restore.rs`
3. **内存与多次 Watch Rebuild 回归**：
   ```bash
   cargo run --profile release-debug -p rspack_benchmark --example module_graph_rebuild_memory
   ROTATE=1 LOOKUP_LOOP=50 cargo run --profile release-debug -p rspack_benchmark --example module_graph_rebuild_memory
   ```
   并配合 `.agents/skills/rspack-allocative/SKILL.md` 采集 Base 与 Flat 的 allocative 快照，重点对比 `ModuleGraph`、`ExportsInfoArtifact`、`AsyncModulesArtifact` 的字节数降幅与多次 rebuild 后的常驻内存曲线。

### 4.3 核心验收口径
- **端到端耗时**：`10000_production-mode`、`arco-pro_production-mode`、`rome_production-mode` 总耗时下降；
- **单 Pass 耗时**：`module_graph_api`、`flag_dependency_exports`、`flag_dependency_usage`、`build_chunk_graph`、`create_concatenate_module` 明显提速；
- **增量 HMR**：`10000_development-mode_hmr` 无退化（`ExportsInfoArtifact` 在 dev 模式消除 `checkpoint()` 整表 clone 后应有正向收益）；
- **内存占用**：`10000_*` 峰值 RSS、`module_graph_rebuild_memory` 表字节数与 `allocative` 图结构内存显著下降，且 `ROTATE=1` 多轮 rebuild 无内存泄漏；
- **正确性与确定性**：全量 Rust / JS 测试通过，同配置重复冷构建产物字节级一致。

---

## 五、后续演进衔接（预留接口）

完成本方案并验收收益后，可无缝衔接下一阶段 `make` 并发无锁建图改造：
- `ModuleIndexTable` 内部 `id_to_idx` 可替换为无锁并发表（如 `papaya::HashMap`），`idx_to_id` 可替换为无锁分页槽；
- `make` 阶段改用固定 Tokio Async Worker 池 + 每个 async task 独占 `LocalShard` + 3 级无锁优先级桶，收尾直接将所有 shard 的边并行压平写入本文设计的 `FrozenAdjacencyCsr`。
