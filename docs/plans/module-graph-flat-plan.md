# Rspack ModuleGraph 扁平化与分片 SoA 改造 PoC 执行方案

> 本文档为独立可执行方案，包含背景、精确的源码落点、数据结构设计与不变量、分步实施清单、验证命令，以及基于 `rspack-ecosystem-benchmark` 与仓内微基准的对比评测流程。

---

## 一、目标、范围与约束

### 1.1 背景与目标
当前 Rspack 的 `ModuleGraph` 中，`DependencyId` 与 `ModuleGraphConnectionId` 已完成向稠密 `u32` 下标 + `PagedSlots` / `DenseIdOverlayMap` 的扁平化迁移，但仍存在三处核心结构性开销：
1. `ModuleIdentifier`（`Ustr`）仍是 `ModuleGraphData::{modules, module_graph_modules}` 及高频伴随表（`ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`、遍历 `visited` 集合等）中的哈希表键；
2. `ModuleGraphModule` 为每个模块单独堆分配两个 `FxHashSet<ModuleGraphConnectionId>`（`outgoing_connections` / `incoming_connections`），造成大量碎堆分配与遍历指针跳转；
3. 占比 95%+ 的 `NormalModule` 均以独立的 `Arc<dyn Module>` 堆对象存储，Seal 期每次读取 `build_meta`、`module_type`、`layer`、`factory_meta` 都要经历 `Arc` 指针追逐 + vtable 虚调用，且热字段与 `loaders` / `request` / `parser_and_generator` 等冷字段混排。

**本阶段目标**（**零新增第三方 crate 依赖**，`parking_lot` 与 `smallvec` 已在 `crates/rspack_core/Cargo.toml` 中）：
1. **分片 Tagged `ModuleIdx(u32)`（8 位分片前缀 + 24 位片内 ID）**：与 Tokio 固定异步 Worker 池一一对应（`shard = 0` 预留给 Seal 临时模块，`shard = 1..=W` 归属各 worker），为当前单线程扁平化与后续无锁并发 `make` 提供统一底座；
2. **分片存储 + `Module` 热冷拆分（SoA）**：将模块拆分为通用热元数据 `ModuleMeta` 分片 `Vec` + `NormalModule` 专属数据分片 `Vec` + 外部/特殊模块 `Arc<dyn Module>` 分片 `Vec`（按 Phase A 热投影 → Phase B 彻底去 `Arc<dyn Module>` 两步平滑落地）；
3. **双向 CSR 邻接表与高频伴随表扁平化**：在 `finish_module_graph_pass` 后无条件构建冻结态双向 CSR（通过 `ShardLayout` 将 `(shard, local)` 零拷贝映射为连续 `0..N`），同步扁平化 `ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`，并将 4 个最热 Seal Pass 切入 `ModuleIdx` + `ModuleMeta` + CSR 内层循环；
4. **持久化缓存容量预分配**：在 `Compiler/metadata` 中记录活跃规模 hint，按分片预分配容量（绝不持久化 `ModuleIdx` 本身）。

### 1.2 非目标（本阶段不做）
- 本 PoC 阶段暂不重写 `make` 阶段 `TaskLoop` 为多线程并发写图（但所有数据结构与分片 ID 均按固定 Tokio Async Worker 池模型设计，完成后可直接接入并发写入）；
- Phase A 不破坏对外 `&ModuleIdentifier` 公开方法签名及 `rspack_binding_api` 行为；
- 不将 `ModuleIdx` 写入持久化缓存文件。

### 1.3 仓库开发约束
- **Allocative 反射约束**：`PagedSlots` 中的定长数组类型必须使用整数字面量（如 `[Option<V>; 1024]`），不可在类型位置使用 `const` 常量名（参见 `crates/rspack_core/src/module_graph/rollback/paged_slots.rs:5`）。
- **测试规范**（见 `AGENTS.md`）：不在普通源码改动中新增散落的 crate 内联 `#[test]` 单元测试，优先复用现有 Rust 测试套件与 `tests/rspack-test/` 集成用例；仅在必要时沿用 `rollback/` 现有数据结构测试模式。
- **构建后再测**：修改 Rust 代码后，运行 JS 测试前必须先 `pnpm run build:binding:dev`（或 `pnpm run build:cli:dev`）；运行性能基准前必须先 `pnpm run build:cli:release`。

---

## 二、数据结构与架构设计

### 2.1 分片 Tagged `ModuleIdx(u32)`、`ShardLayout` 与 `ModuleIndexTable`

- **新建文件**：`crates/rspack_core/src/module_graph/module_index.rs`（在 `crates/rspack_core/src/module_graph/mod.rs` 导出并 re-export）

#### 1. `ModuleIdx` 位布局（8 位分片前缀 + 24 位片内下标）
```rust
/// 位布局: [31..24] = shard_id (0..255), [23..0] = local_id (0..16,777,215)
/// - shard = 0: 预留给 Seal 阶段临时新增的模块（如 ConcatenatedModule），reset() 时整片 clear
/// - shard = 1..=W: 与固定 Tokio Async Worker 池一一对应（单线程阶段默认使用 shard = 1）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModuleIdx(pub u32);

pub const SEAL_SHARD_ID: u8 = 0;
pub const DEFAULT_MAKE_SHARD_ID: u8 = 1;
pub const MAX_SHARDS: usize = 256;
pub const LOCAL_ID_MASK: u32 = 0x00FF_FFFF;

impl ModuleIdx {
  #[inline]
  pub const fn new(shard: u8, local: u32) -> Self {
    debug_assert!(local <= LOCAL_ID_MASK);
    Self(((shard as u32) << 24) | local)
  }

  #[inline]
  pub const fn shard(self) -> usize {
    (self.0 >> 24) as usize
  }

  #[inline]
  pub const fn local(self) -> usize {
    (self.0 & LOCAL_ID_MASK) as usize
  }
}

/// 仅用于单次 Seal 瞬态表（CSR offsets / visited BitSet）的紧凑 0..N 下标
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DenseModuleIdx(pub u32);

/// 在 finish_module_graph_pass 时计算一次（仅占几十字节，常驻 L1 Cache），
/// 把各分片的 (shard, local) 零拷贝映射为连续的 0..total_slots 区间。
#[derive(Debug, Default, Clone)]
pub struct ShardLayout {
  shard_base: Vec<u32>, // len = shard_count + 1
}

impl ShardLayout {
  pub fn from_shard_lens(lens: &[usize]) -> Self {
    let mut shard_base = Vec::with_capacity(lens.len() + 1);
    let mut acc: u32 = 0;
    for &len in lens {
      shard_base.push(acc);
      acc = acc
        .checked_add(u32::try_from(len).expect("module count overflow u32"))
        .expect("total module count overflow u32");
    }
    shard_base.push(acc);
    Self { shard_base }
  }

  #[inline]
  pub fn total_slots(&self) -> usize {
    self.shard_base.last().copied().unwrap_or(0) as usize
  }

  /// 1 次 L1 查表 + 1 次加法，将稀疏 Tagged ModuleIdx 映射为连续 0..N
  #[inline]
  pub fn try_to_dense(&self, idx: ModuleIdx) -> Option<DenseModuleIdx> {
    let shard = idx.shard();
    let start = *self.shard_base.get(shard)?;
    let end = *self.shard_base.get(shard + 1)?;
    let local = idx.local() as u32;
    let dense = start + local;
    (dense < end).then_some(DenseModuleIdx(dense))
  }
}
```

#### 2. `ModuleIndexTable`（支持分片分配与 `shard = 0` 极简回滚）
```rust
#[derive(Debug)]
pub struct ModuleIndexTable {
  id_to_idx: IdentifierMap<ModuleIdx>,
  /// 每个分片各自维护 local_id -> ModuleIdentifier，支持按 shard 独立分配与 O(1) 反查
  /// shards[0] 专用于 Seal 期临时模块；shards[1..=W] 对应 worker 1..=W
  shards: Vec<Vec<ModuleIdentifier>>,
}

impl ModuleIndexTable {
  pub fn new(worker_count: usize, per_shard_capacity: usize) -> Self {
    let total_shards = worker_count.clamp(1, MAX_SHARDS - 1) + 1;
    let mut shards = Vec::with_capacity(total_shards);
    shards.push(Vec::new()); // shard 0: Seal 临时模块
    for _ in 1..total_shards {
      shards.push(Vec::with_capacity(per_shard_capacity));
    }
    Self {
      id_to_idx: IdentifierMap::with_capacity_and_hasher(
        per_shard_capacity.saturating_mul(worker_count),
        Default::default(),
      ),
      shards,
    }
  }

  pub fn intern_in_shard(&mut self, shard: u8, id: ModuleIdentifier) -> (ModuleIdx, bool) {
    if let Some(&idx) = self.id_to_idx.get(&id) {
      return (idx, false);
    }
    let slot_vec = &mut self.shards[shard as usize];
    let local = u32::try_from(slot_vec.len()).expect("too many modules in shard");
    assert!(local <= LOCAL_ID_MASK, "shard local_id exceeds 24-bit limit");
    let idx = ModuleIdx::new(shard, local);
    slot_vec.push(id);
    self.id_to_idx.insert(id, idx);
    (idx, true)
  }

  #[inline]
  pub fn get_idx(&self, id: &ModuleIdentifier) -> Option<ModuleIdx> {
    self.id_to_idx.get(id).copied()
  }

  #[inline]
  pub fn get_id(&self, idx: ModuleIdx) -> ModuleIdentifier {
    self.shards[idx.shard()][idx.local()]
  }

  pub fn shard_lens(&self) -> Vec<usize> {
    self.shards.iter().map(Vec::len).collect()
  }

  /// 回滚 Seal 阶段新增的临时模块（shard 0）：直接清空 shards[0]，make 阶段分片 1..=W 编号永久稳定
  pub fn reset_seal_shard(&mut self) {
    for id in self.shards[SEAL_SHARD_ID as usize].drain(..) {
      self.id_to_idx.remove(&id);
    }
  }
}

pub type SharedModuleIndexTable = Arc<RwLock<ModuleIndexTable>>;
```

#### 3. 关键生命周期、Tokio 约束与隔离不变量
1. **Tokio 分片归属原则（防 `.await` 跨线程迁移坑）**：
   - 分片 ID `1..=W` 绑定到 **固定 Tokio Async Worker Task 编号**，而不是 OS 线程 ID（Tokio 多线程运行时下，task 在 TSFN `.await` 前后会切换 OS 线程）。每个 worker task 独占对应分片的所有权 / `&mut Shard`，跨 `.await` 零锁、零 `RefCell`。
   - **读写阶段隔离**：普通 `Vec::push` 会触发扩容搬迁，因此写入期间不可由其他线程并发读普通 `Vec`。本阶段单线程 `make` 及后续并发 `make` 均遵守「`make` 期各 worker 独占写入分片 → `repair` 结束收回分片 → `Seal` 全程只读并发访问」的阶段屏障（若后续确实需要 `make` 期内跨分片实时读，只需把分片底层 `Vec<Option<T>>` 替换为永不搬迁旧地址的固定页链 `PagedShard<T>`，上层 `ModuleIdx` 编码完全不变）。
2. **`shard = 0` 专供 Seal 期临时模块（零 undo 开销）**：
   - `make` 期模块（`repair/add.rs:135`）写入 `shard = 1..=W`（当前单线程默认写 `DEFAULT_MAKE_SHARD_ID = 1`）。
   - Seal 期 `ModuleConcatenationPlugin`（`crates/rspack_plugin_javascript/src/plugin/module_concatenation_plugin.rs:2121`）新增的临时 `ConcatenatedModule` 统一写入 `SEAL_SHARD_ID = 0`。
   - 下次增量 `rebuild` 调用 `ModuleGraph::reset()` 时，只需清空 `shard = 0` 的槽位与索引表项，**不需要为 Seal 新增模块维护 `undo_stack`**，也不会在 watch 模式下泄漏临时模块 ID。
3. **确定性禁令**：
   - `ModuleIdx` 包含分片前缀，依赖调度顺序，**严禁**作为模块 ID 分配、chunk 排序或 Hash 计算的依据（排序仍按 `ModuleIdentifier` / AST 依赖顺序 / `pre_order_index`）。
4. **`SharedModuleIndexTable` 跨 Artifact 共享与 `ModuleExecutor` 隔离**：
   - 多个兼容 API 不传 `&ModuleGraph`（如 `ExportsInfoArtifact::get_exports_info(&self, &ModuleIdentifier)`、`ModuleGraph::is_async(&AsyncModulesArtifact, &ModuleIdentifier)`）。主 `Compilation` 在 `Compilation::new`（`crates/rspack_core/src/compilation/mod.rs`）创建一份 `SharedModuleIndexTable`，注入 `build_module_graph_artifact.module_graph`、`exports_info_artifact`、`async_modules_artifact`、`imported_by_defer_modules_artifact`；增量 `IncrementalArtifacts::recover`（`crates/rspack_core/src/artifacts/incremental_artifacts.rs`）恢复后保持共享同一句柄。
   - `ModuleExecutor`（`crates/rspack_core/src/compilation/build_module_graph/module_executor/mod.rs:61-75`）独立持有 `make_artifact` 与 `exports_info_artifact`，在 `ModuleExecutor::default()` 中为其新建独立的 `SharedModuleIndexTable`（`worker_count = 1`），与主 `Compiler` 编号空间 100% 隔离。
5. **持久化缓存容量提示（绝不持久化 `ModuleIdx`）**：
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
   - 读取时做安全上限 clamp（例如 `last_module_count.min(1_000_000)`、`last_connection_count.min(4_000_000)`），按 `ceil(last_module_count * 1.1 / worker_count)` 预分配各分片 `Vec` 与 `PagedSlots` 容量。

---

### 2.2 分片容器与扩展基础容器

涉及文件：
- `crates/rspack_core/src/module_graph/sharded.rs`（新建：`ShardedTable`、`ShardedOverlayTable`、`ShardedModuleBitSet`、`DenseModuleBitSet`）
- `crates/rspack_core/src/module_graph/rollback/paged_slots.rs`
- `crates/rspack_core/src/module_graph/rollback/dense_id_overlay_map.rs`

#### 1. 跨 rebuild 稳定的分片容器（按 `(idx.shard(), idx.local())` 寻址）
- **`ShardedTable<V>`**：
  - 结构：`shards: Vec<Vec<Option<V>>>`（长度 `W + 1`），`live: usize`。
  - 支持：`new(worker_count, per_shard_cap)`、`insert(idx: ModuleIdx, v: V)`、`remove(idx: ModuleIdx) -> Option<V>`、`get(idx: ModuleIdx) -> Option<&V>`、`get_mut(idx: ModuleIdx) -> Option<&mut V>`、`clear_seal_shard()`、`iter()`、`par_iter()`、`stats()`。
  - `remove` 将槽位置 `None`（不搬移后续 `local_id`，确保其他模块索引永久稳定；若 watch 长期运行产生大量删改，可在 `ModuleShard` 内为单个分片维护轻量 `free_list: Vec<u32>` 复用已撤销槽位或保持只增不移）。
- **`ShardedOverlayTable<V>`**（替代 `OverlayMap<ModuleIdentifier, ModuleGraphModule>`）：
  - 结构：`base: ShardedTable<V>`、`overlay: Option<ShardedTable<OverlayValue<V>>>`、`checkpointed: bool`。
  - 特性：
    - `checkpoint()` 开启 overlay 模式；
    - 写入 `SEAL_SHARD_ID`（`shard = 0`）直接落入 `overlay`（或在 `reset()` 时整片丢弃）；
    - 修改 `shard 1..=W` 中已有条目（如 `code_splitter` 写 `depth`/`pre_order_index`、`SideEffectsFlagPlugin` 改连接）时，按需 clone 单条进 `overlay`；
    - `reset()` 一键 `self.overlay = None; self.checkpointed = false;`。
- **`ShardedModuleBitSet`**（用于跨 rebuild 恢复的 `AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`）：
  - 结构：`shards: Vec<Vec<u64>>`，按 `(idx.shard(), idx.local())` 位寻址，**跨 rebuild 新增模块不会导致位下标漂移**。
- **`DenseModuleBitSet`**（用于单次 Seal 瞬态集合：`visited`、`FrozenAdjacencyCsr::{modified_out, modified_in}`）：
  - 结构：`words: Vec<u64>`，按 `DenseModuleIdx(0..N)` 位寻址，最紧凑、支持极速按字扫描与 `clear()`。

#### 2. `PagedSlots` 与 `DenseIdOverlayMap` 扩展（供 `ExportsInfoArtifact` 与 `DependencyId` 表使用）
- **`PagedSlots<V>`**（`paged_slots.rs`）：
  - 新增 `with_flat_capacity(cap: usize)`（仅 `Vec::with_capacity(cap.next_multiple_of(PAGE_SIZE))`，保持 `len == 0` 避免误触发 `demote_flat`）；
  - 新增 `live_len(&self) -> usize`、`iter_mut(&mut self)`、`par_iter(&self)`、`par_iter_mut(&mut self)`。
- **`DenseIdOverlayMap<K, V>`**（`dense_id_overlay_map.rs`）：
  - 新增 `with_flat_capacity(cap: usize)`、`len(&self) -> usize`、`iter(&self)`、`has_checkpoint(&self) -> bool`、`par_iter_mut(&mut self)`（若已 `checkpoint()`，则先将未物化的 `base` 存活项物化进 `overlay` 后并行可变迭代，满足 `ExportsInfoArtifact::reset_all_exports_info_used()`）。

---

### 2.3 `Module` 热冷拆分（`ModuleMeta` Vec + `NormalModuleData` Vec + 外部 `Arc<dyn Module>`）

对照 `crates/rspack_core/src/normal_module.rs:84-126` 与全仓约 15 个 `impl Module` 类型（`NormalModule` 占 95%+，其余为 `ConcatenatedModule`、`ExternalModule`、`ContextModule`、`RawModule`、`CssModule`、MF/DLL/RSC 等），将 `ModuleGraphData::modules` 改造为按分片组织的 **`ShardedModuleStore`**：

#### 分片布局（每个分片 `s` 对应 `shards[s]`）
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModulePayload {
  /// 指向同分片 normal_modules 下标（Phase B 启用）
  Normal(u32),
  /// 指向同分片 other_modules 下标
  Other(u32),
}

/// 紧凑热元数据：与 ModuleIdx 一一对应，Seal 高频遍历直读，零 vtable、零 Arc 解引用
#[derive(Debug, Clone)]
pub struct ModuleMeta {
  pub identifier: ModuleIdentifier,
  pub module_type: ModuleType,
  pub layer: Option<ModuleLayer>,
  pub payload: ModulePayload,
  // 高频 Seal 字段（FlagDependencyExports / Usage / SideEffects / Concatenation / CodeSplitter）
  pub build_meta: BuildMeta,
  pub factory_meta: FactoryMetaStore,
  pub is_normal_module: bool,
  pub has_top_level_await: bool,
  pub side_effect_free_declared: Option<bool>,
  pub side_effect_free_analyzed: Option<bool>,
}

/// 分片 s 的模块仓库
#[derive(Debug, Default)]
pub struct ModuleShard {
  /// 1. 通用热元数据（按 local_id 直接下标访问）
  pub metas: Vec<Option<ModuleMeta>>,

  // --- Phase A（低改动面，先拿 80% 遍历与缓存收益）---
  /// 冷侧仍先持有现有 ModuleRef，外部插件 &ModuleRef 零破坏
  pub modules: Vec<Option<ModuleRef>>,

  // --- Phase B（彻底去 NormalModule 的 Arc<dyn Module>）---
  // /// 2. NormalModule 冷/专属数据，紧致平铺在 Vec 中，无 Arc 堆分配
  // pub normal_modules: Vec<Option<NormalModuleData>>,
  // /// 3. 外部 / 特殊模块（< 5%），走 Arc<dyn Module>
  // pub other_modules: Vec<Option<Arc<dyn Module>>>,
}
```

#### Phase A → Phase B 两步演进设计（避免一次性修改 30+ crate 失控）
- **Phase A（Step 2 ~ Step 4，先拿核心收益并跑出完整 Bench）**：
  - `ModuleShard` 同时维护 `metas: Vec<Option<ModuleMeta>>` 与 `modules: Vec<Option<ModuleRef>>`。
  - `add_module` 写入模块时同步填充 `ModuleMeta`（`make` 期只写一次；`Seal` 新增的 `ConcatenatedModule` 落入 `shard = 0`）。
  - 4 个热点 Seal Pass 中只读 `identifier` / `module_type` / `build_meta` / `factory_meta` / `layer` / `has_top_level_await` / `side_effect_free` 的路径**直接读 `module_meta_by_idx(idx)`**（零 vtable、零 `Arc` 解引用、连续 Cache Line 扫描），而对外 `&ModuleRef` API 与所有其他插件保持 100% 兼容。
- **Phase B（Step 5，彻底消除 95%+ 模块的 `Arc<dyn Module>` 分配）**：
  - 将 `NormalModule` 拆成 `ModuleMeta`（热字段）+ `NormalModuleData`（冷/专属字段：`context`、`request`、`user_request`、`raw_request`、`parser_and_generator`、`match_resource`、`resource_data`、`loaders`、`loader_metadata`、`effect_indices`、`extract_source_map`、`cached_source_sizes`、`build_result`、`asset_filename_override`）。
  - `BuildTask::background_run` 内 `NormalModule` 先作为独立局部结构体完成异步 `build`（含 `.await` TSFN），完成后一次性拆分为 `(ModuleMeta, NormalModuleData)` move 进本 worker 分片的 `metas` 与 `normal_modules`，全程零跨 `.await` 借用。
  - `ModuleGraph` 查询接口从 `Option<&ModuleRef>` 升级为轻量可复制视图 `Option<ModuleView<'_>>`：
    ```rust
    #[derive(Clone, Copy)]
    pub enum ModuleView<'a> {
      Normal(&'a ModuleMeta, &'a NormalModuleData),
      Other(&'a ModuleMeta, &'a dyn Module),
    }
    ```
    - `Normal` 分支走静态分发（零 vtable），`Other` 分支转发给 `&dyn Module`；
    - `rspack_binding_api` 与 `rspack_stats` 按 `ModuleIdentifier` / `ModuleIdx` 获取 `ModuleView<'_>`（按需保留轻量适配层）。

---

### 2.4 扁平化 `ModuleGraphData`、`ModuleGraphModule`、`ModuleGraphConnection` 与双向 CSR

涉及文件：
- `crates/rspack_core/src/module_graph/mod.rs`
- `crates/rspack_core/src/module_graph/module.rs`
- `crates/rspack_core/src/module_graph/connection.rs`
- `crates/rspack_core/src/module_graph/internal.rs`

#### 结构体改造清单

| 组件 / 字段 | 现状 | 改造后 | 说明 |
| --- | --- | --- | --- |
| `ModuleGraphData::module_index_table` | 无 | `SharedModuleIndexTable` | 统一维护 `ModuleIdentifier <-> ModuleIdx(shard, local)` |
| `ModuleGraphData::modules` | `RollbackMap<ModuleIdentifier, ModuleRef, ...>` | `ShardedModuleStore`（`shard 0` 专供 Seal，reset 直接 clear；`shard 1..=W` 存 `make` 模块 + 热 `ModuleMeta`） | 消除哈希表；`make` 零锁分片写；Seal 零 undo 回滚；热点字段零 vtable |
| `ModuleGraphData::module_graph_modules` | `OverlayMap<ModuleIdentifier, ModuleGraphModule, ...>` | `ShardedOverlayTable<ModuleGraphModule>` | 按 `(shard, local)` 直接下标访问，消除双层哈希 |
| `ModuleGraphConnection` | 仅存 `module_identifier` / `original_module_identifier` | 增加 `module_idx: ModuleIdx`、`original_module_idx: Option<ModuleIdx>` | 图遍历直接拿 `ModuleIdx` 跳转，彻底跳过 `id_to_idx` |
| `ModuleGraphModule` 邻接表 | `FxHashSet<ModuleGraphConnectionId>` × 2 | 紧凑集合 `CompactConnectionSet`（`<= 32` 用内联 `SmallVec<[ModuleGraphConnectionId; 4]>`，`> 32` 升级 `FxHashSet` 防止超热门模块 `cutout` 退化）+ 冻结态 `FrozenAdjacencyCsr` | 消除 95%+ 模块的 `2 * N` 碎堆哈希表，同时兼顾极少数超高入度模块（如 `react`）的 O(1) 删除 |
| `ModuleGraphData::frozen_adjacency` | 无 | `Option<FrozenAdjacencyCsr>` | 在 `finish_module_graph_pass` 后**无条件**构建，`reset()` 时清空 |
| `dependencies` / `connections` / `dependency_id_to_*` | 已有 `PagedSlots` / `DenseIdOverlayMap` | 保留不变，接入 `Meta` 预分配 | 与分片预分配风格统一 |

#### 冻结态双向 CSR 结构（通过 `ShardLayout` 零拷贝映射到 `0..N`）
```rust
#[derive(Debug, Default)]
pub struct FrozenAdjacencyCsr {
  /// 将 (shard, local) 映射到 0..N 的 L1 常驻前缀和表
  pub layout: ShardLayout,
  pub out_offsets: Vec<u32>,                    // len = layout.total_slots() + 1
  pub out_edges: Vec<ModuleGraphConnectionId>,  // 节点 d 的出边: out_edges[out_offsets[d]..out_offsets[d + 1]]
  pub in_offsets: Vec<u32>,                     // len = layout.total_slots() + 1
  pub in_edges: Vec<ModuleGraphConnectionId>,   // 节点 d 的入边: in_edges[in_offsets[d]..in_offsets[d + 1]]
  /// Seal 期发生过邻接表增删的少量节点（按 DenseModuleIdx 索引），读取时回退到 overlay；
  /// Seal 期新创建的 shard=0 节点（layout.try_to_dense 返回 None）自动回退到 overlay。
  pub modified_out: DenseModuleBitSet,
  pub modified_in: DenseModuleBitSet,
}
```

#### CSR 冻结时机与全量图修改入口（避坑清单）
1. **无条件冻结**：
   - 现有 `module_graph.checkpoint()` 在 `crates/rspack_core/src/compilation/build_module_graph/pass.rs:96-104` 仅在开启 `IncrementalPasses::BUILD_MODULE_GRAPH` 时调用。
   - **`module_graph.freeze_adjacency()` 必须在 `run_build_module_graph_phase` 的 `finish_module_graph_pass(compilation).await?` 之后无条件调用**，确保生产模式冷构建同样走 CSR！
   - 构建 CSR 时，对每个节点的出边/入边切片按 `ModuleGraphConnectionId`（确定性创建顺序）排序，保证遍历 100% 确定性。
   - 在 `ModuleGraph::reset()` 中清空 `frozen_adjacency = None`、清空 `modules` 与 `module_index_table` 的 `shard = 0`、并 reset `module_graph_modules` / `connections` / `dependency_id_to_connection_id` 的 overlay。
2. **必须同步 `ModuleIdx` 与 CSR 脏标记的全部图修改入口**：
   - `add_module_graph_module`（`module_graph/mod.rs:468`）：`make` 期写入 worker shard；`frozen_adjacency.is_some()`（Seal 期 `ConcatenatedModule`）写入 `SEAL_SHARD_ID = 0`。
   - `add_module`（`module_graph/mod.rs:602`）：查 `get_idx`（若尚无则按当前阶段分配 shard），同步写入 `ModuleMeta` 与 `ModuleRef`（Phase B 拆入 `normal_modules` / `other_modules`）。
   - `set_resolved_module`（`module_graph/mod.rs:768`）：填充 `ModuleGraphConnection::{module_idx, original_module_idx}`；冻结态下标脏。
   - `do_update_module`（`module_graph/mod.rs:1128`，`SideEffectsFlagPlugin`）：更新 `connection.module_idx`，对旧/新目标节点标 `modified_in`。
   - `move_module_connections`（`module_graph/mod.rs:512`）：更新 `original_module_idx` / `module_idx`，对 `old_module`、`new_module` 标 `modified_out` / `modified_in`。
   - `batch_copy_connections`（`module_graph/mod.rs:923`，`ModuleConcatenationPlugin`）：更新 `original_module_idx`，对源标 `modified_out`、对目标标 `modified_in`。
   - `batch_set_connections_original_module`（`module_graph/mod.rs:1206`）：同步更新 `original_module_idx`。
   - `batch_set_connections_module`（`module_graph/mod.rs:1218`）：同步更新 `module_idx`。
   - `batch_add_connections`（`module_graph/mod.rs:1230`）与 `batch_remove_connections`（`module_graph/mod.rs:1254`）：按非空 `outgoings`/`incomings` 标脏。
   - `revoke_dependency` / `revoke_module`（`module_graph/mod.rs:369, 430`）：在 `make`/`cutout` 阶段（`frozen_adjacency` 已清空）通过 `get_idx` 定位分片槽位并置 `None`。
3. **对外兼容与内部高速接口**：
   - 保留全部 `&ModuleIdentifier` 公开方法（内部查一次 `module_idx(id)` 转发）；
   - 新增内部高速接口：`module_idx`、`module_id_by_idx`、`shard_layout`、`module_meta_by_idx`、`module_by_idx`、`module_graph_module_by_idx`、`outgoing_connection_ids_by_idx`（未标脏直返 `&[ModuleGraphConnectionId]` CSR 切片）、`incoming_connection_ids_by_idx`、`get_outgoing_connections_by_idx`、`get_incoming_connections_by_idx`。
4. **内存统计更新**：
   - 扩展 `ModuleGraph::dense_storage_stats()`（`crates/rspack_core/src/module_graph/mod.rs:216`）与 `xtask/benchmark/examples/module_graph_rebuild_memory.rs`，统计 `modules`（含 `metas` / `normal_modules` / `other_modules`）、`module_graph_modules`、`frozen_adjacency`。

---

### 2.5 扁平化高频伴随 Artifact

#### 1. `ExportsInfoArtifact`（`crates/rspack_core/src/artifacts/exports_info_artifact.rs`）
- **前置修复：`ExportsInfo(u32)` 从全局静态自增改为 per-Artifact 0-based 分配**：
  - 现状：`crates/rspack_core/src/exports/exports_info.rs:11-16` 使用全局 `NEXT_EXPORTS_INFO_UKEY: AtomicU32`。若直接放进 `PagedSlots`，多 `Compiler` 或连续测试后 ID 起点极大，会退化为稀疏分页。
  - 改造：
    1. 为 `ExportsInfo(u32)` 实现 `From<u32>` 与 `Deref<Target = u32>`；
    2. 在 `ExportsInfoArtifact` 新增 `pub fn alloc_exports_info(&mut self) -> ExportsInfoData`（按 `DenseIdOverlayMap::next_index()` 从 0 分配）；
    3. 全仓仅 2 处调用 `ExportsInfoData::default()`：`crates/rspack_core/src/artifacts/exports_info_artifact.rs:34` 与 `crates/rspack_plugin_javascript/src/plugin/flag_dependency_exports_plugin.rs:704`（该处已持有 `&mut ExportsInfoArtifact`）。
    4. `checkpoint()`（`crates/rspack_core/src/compilation/finish_modules/mod.rs:30`）后新分配的 `ExportsInfo` 落入 overlay，`reset()` 时 `next_index()` 自动回退到 base 边界。
- **存储扁平化**：
  - `module_index_table: SharedModuleIndexTable`
  - `module_exports_info: ShardedTable<ExportsInfo>`（按 `(idx.shard(), idx.local())` 索引，跨 rebuild 稳定；`reset()` 同步 `clear_seal_shard()`）
  - `exports_info_map: DenseIdOverlayMap<ExportsInfo, ExportsInfoData>`（替代 `RollbackAtomMap`，dev 模式消除 `checkpoint()` 全量 `HashMap::clone()`；prod 模式 `reset_all_exports_info_used()` 走 `DenseIdOverlayMap::par_iter_mut()`）。
- **新增高速接口**：`get_exports_info_by_idx`、`get_exports_info_optional_by_idx`、`get_exports_info_data_by_idx`、`get_exports_info_data_mut_by_idx`、`set_exports_info_by_idx`（保留原有 `&ModuleIdentifier` 方法）。

#### 2. `AsyncModulesArtifact` 与 `ImportedByDeferModulesArtifact`
- 涉及文件：`crates/rspack_core/src/artifacts/async_modules_artifact.rs`、`crates/rspack_core/src/artifacts/imported_by_defer_modules_artifact.rs`。
- 改造：
  - 内部由 `IdentifierSet` 改为 `{ bits: ShardedModuleBitSet, module_index_table: SharedModuleIndexTable }`（因为二者会被 `IncrementalArtifacts::recover` 跨 rebuild 恢复，必须使用按 `(shard, local)` 寻址的 `ShardedModuleBitSet` 防止下标漂移）；
  - 暴露零开销 `contains_idx`、`insert_idx`、`remove_idx`、`iter_idx` 与兼容的 `contains`、`insert`、`remove`、`iter`；在 `ModuleGraph` 新增 `is_async_by_idx` / `set_async_by_idx` / `is_deferred_by_idx`。

---

### 2.6 4 个热点 Seal Pass 切入 `ModuleIdx` + `ModuleMeta` + CSR

1. **`FlagDependencyExportsPlugin`**（`crates/rspack_plugin_javascript/src/plugin/flag_dependency_exports_plugin.rs`）：
   - `visited` / 待处理队列改用 `DenseModuleBitSet`（借助 `ShardLayout`）与 `VecDeque<ModuleIdx>`；
   - 出边遍历直调 `get_outgoing_connections_by_idx`，通过 `conn.module_idx` 跳转；
   - 模块属性读 `module_meta_by_idx`（零 vtable），`ExportsInfo` 走 `*_by_idx`，第 704 行改用 `alloc_exports_info()`。
2. **`FlagDependencyUsagePlugin`**（`crates/rspack_plugin_javascript/src/plugin/flag_dependency_usage_plugin.rs`）：
   - BFS 队列与去重表改用 `ModuleIdx` + 按 `DenseModuleIdx` 索引的 `Vec` / `DenseModuleBitSet`；
   - 出边、`ModuleMeta`、`ExportsInfo` 读写全走 `*_by_idx`。
3. **`BuildChunkGraph` / `CodeSplitter`**（`crates/rspack_core/src/compilation/build_chunk_graph/code_splitter.rs`、`crates/rspack_core/src/compilation/build_chunk_graph/mod.rs`）：
   - `assign_depths` 与模块顺序遍历（`pre_order_index` / `post_order_index` / `depth`）的内层 `visited` 与出边遍历改用 `ModuleIdx` + `DenseModuleBitSet` + CSR 切片。
4. **`ModuleConcatenationPlugin`**（`crates/rspack_plugin_javascript/src/plugin/module_concatenation_plugin.rs`）：
   - 入边/出边遍历改走 `get_incoming_connections_by_idx` / `get_outgoing_connections_by_idx`；
   - 候选检查、bailout、`ModuleMeta`（`build_meta` / `module_type` / `is_normal_module`）、`AsyncModules` / `ExportsInfo` 查询全走 `*_by_idx`。

---

## 三、分步实施顺序与阶段门禁

建议按以下 5 步分批提交，每步保持全量可编译、可验证：

### Step 1：分片索引基础设施与缓存容量提示
1. 新增 `crates/rspack_core/src/module_graph/module_index.rs`（`ModuleIdx` 8+24 位编码、`DenseModuleIdx`、`ShardLayout`、`ModuleIndexTable`、`SharedModuleIndexTable`）。
2. 新增 `crates/rspack_core/src/module_graph/sharded.rs`（`ShardedTable`、`ShardedOverlayTable`、`ShardedModuleBitSet`、`DenseModuleBitSet`）。
3. 扩展 `PagedSlots`（`with_flat_capacity`、`live_len`、`iter_mut`、`par_iter`、`par_iter_mut`）与 `DenseIdOverlayMap`（`with_flat_capacity`、`len`、`iter`、`has_checkpoint`、`par_iter_mut`）。
4. 接入主 `Compilation` 与 `ModuleExecutor` 各自的独立 `SharedModuleIndexTable`（确保 `IncrementalArtifacts::recover` 跨 rebuild 一致）。
5. 扩展 `crates/rspack_core/src/compiler/mod.rs` 的 `Meta`，记录并读取（clamp）`last_module_count`、`last_connection_count`。
- **验证**：`cargo check --workspace && pnpm run test:rs`。

### Step 2：分片 `ModuleGraph` 节点表 + 热 `ModuleMeta`（Phase A）
1. 实现 `ShardedModuleStore`（Phase A：`metas: Vec<Option<ModuleMeta>>` + `modules: Vec<Option<ModuleRef>>`，`shard = 0` 专供 Seal `ConcatenatedModule`）。
2. 将 `ModuleGraphData::{modules, module_graph_modules}` 迁移到 `ShardedModuleStore` / `ShardedOverlayTable<ModuleGraphModule>`。
3. 为 `ModuleGraphConnection` 增加 `module_idx`、`original_module_idx`，同步更新第 2.4 节列出的全部图写入/重定向方法。
4. `ModuleGraph::reset()` 清空 `shard = 0` 与各 overlay；保留 `&ModuleIdentifier` 外部兼容接口并暴露 `*_by_idx` / `module_meta_by_idx`。
5. 扩展 `ModuleGraph::dense_storage_stats()` 与 `xtask/benchmark/examples/module_graph_rebuild_memory.rs`。
- **验证**：
  ```bash
  pnpm run test:rs
  pnpm run build:binding:dev
  pnpm --dir tests/rspack-test run test:base
  ```

### Step 3：双向 CSR 邻接表与伴随 Artifact 扁平化
1. 将 `ModuleGraphModule` 邻接表替换为 `CompactConnectionSet`（`SmallVec` + 超大度数升级 `FxHashSet`）。
2. 实现 `FrozenAdjacencyCsr`（内含 `ShardLayout`），在 `crates/rspack_core/src/compilation/build_module_graph/pass.rs` 的 `finish_module_graph_pass` 后**无条件**调用 `module_graph.freeze_adjacency()`；在所有 Seal 图修改入口正确置位 `modified_out` / `modified_in`。
3. 将 `ExportsInfo` 改为 per-Artifact 0-based 分配并实现 `Deref<Target = u32>`，扁平化 `ExportsInfoArtifact`（`ShardedTable<ExportsInfo>` + `DenseIdOverlayMap<ExportsInfo, ExportsInfoData>`）。
4. 扁平化 `AsyncModulesArtifact` 与 `ImportedByDeferModulesArtifact` 为 `ShardedModuleBitSet`。
- **验证**：
  ```bash
  pnpm run test:rs
  pnpm run build:binding:dev
  pnpm --dir tests/rspack-test run test:base
  pnpm run test:hot
  pnpm --dir tests/rspack-test run test -t "cacheCases"
  ```

### Step 4：4 个热点 Pass 切入 `ModuleIdx` + `ModuleMeta` + CSR（Phase A 验收与 Bench 门禁）
1. 按第 2.6 节依次改造 `FlagDependencyExportsPlugin`、`FlagDependencyUsagePlugin`、`BuildChunkGraph / CodeSplitter`、`ModuleConcatenationPlugin`。
2. 全量检查与确定性验证（同生产配置连续 5 次冷构建产物 hash 100% 一致）：
   ```bash
   cargo fmt --all --check
   pnpm run lint:rs
   pnpm run test:rs
   pnpm run build:cli:dev
   pnpm --dir tests/rspack-test run test:base
   pnpm run test:hot
   pnpm --dir tests/rspack-test run test -t "cacheCases"
   ```
3. **执行第四节 Benchmark（Gate 1）**：记录 Phase A 相对 Base 的耗时、单 Pass 提速与 RSS / allocative 降幅。

### Step 5（Phase B）：`NormalModule` 彻底脱离 `Arc<dyn Module>`
1. 将 `NormalModule` 拆分为 `ModuleMeta` + `NormalModuleData`，`ModuleShard` 切换为 `metas: Vec<Option<ModuleMeta>>` + `normal_modules: Vec<Option<NormalModuleData>>` + `other_modules: Vec<Option<Arc<dyn Module>>>`。
2. 在 `BuildTask::background_run` 完成后将 `NormalModule` 拆分 move 进分片 `Vec`；新增轻量值类型 `ModuleView<'a>`（`Normal(&'a ModuleMeta, &'a NormalModuleData)` / `Other(&'a ModuleMeta, &'a dyn Module)`），完成 `ModuleGraph` 调用方与 `rspack_binding_api` / `rspack_stats` 适配。
3. 重复 Step 4 全量测试与第四节 Benchmark（Gate 2），量化去除 95%+ `Arc<dyn Module>` 堆分配与虚调用后的额外 RSS 与 CPU 净收益。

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
覆盖高模块密度（放大图存储、vtable 与遍历开销）、真实复杂应用（Tree-shaking / Scope Hoisting / CSS）及增量 HMR（验证分片 `ModuleIdx` 跨 rebuild 稳定、`shard = 0` 清空与 `DenseIdOverlayMap::reset()`）：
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
> 建议在空闲环境每个 job 连续跑 3 轮取中位数，优先直接对比同机的 `output-base` 与 `output-flat` JSON 指标，消除远端机器噪声；Phase A（Step 4）与 Phase B（Step 5）分别存档对比。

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
   并配合 `.agents/skills/rspack-allocative/SKILL.md` 采集 Base / Phase A / Phase B 的 allocative 快照，重点对比 `ModuleGraph`（`ModuleShard`、`ModuleGraphModule`、`FrozenAdjacencyCsr`）、`ExportsInfoArtifact`、`AsyncModulesArtifact` 的字节数降幅与多次 rebuild 后的常驻内存曲线。

### 4.3 核心验收口径
- **端到端耗时**：`10000_production-mode`、`arco-pro_production-mode`、`rome_production-mode` 总耗时下降；
- **单 Pass 耗时**：`module_graph_api`、`flag_dependency_exports`、`flag_dependency_usage`、`build_chunk_graph`、`create_concatenate_module` 明显提速；
- **增量 HMR**：`10000_development-mode_hmr` 无退化（`ExportsInfoArtifact` 去除 dev 模式 `checkpoint()` 整表 clone 与 `shard = 0` 直接 clear 应有正向收益）；
- **内存占用**：`10000_*` 峰值 RSS、`module_graph_rebuild_memory` 表字节数与 `allocative` 图结构内存显著下降（Phase B 进一步消除 `NormalModule` 的 `Arc` 堆碎片），且 `ROTATE=1` 多轮 rebuild 无内存泄漏；
- **正确性与确定性**：全量 Rust / JS 测试通过，同配置重复冷构建产物字节级一致。

---

## 五、后续演进衔接（Tokio 异步并发 `make`）

完成本方案后，下一阶段可直接无缝切换 `make` 并发写入，核心数据结构零返工：
1. **固定 `W` 个 Tokio Async Worker Task（编号 `1..=W`）**：每个 worker task 启动时独占自己的 `ModuleShard` + `LocalShard`（邻接边 staging、离线 `FileCounter` / `FactorizeInfo`），`ModuleIdx::new(worker_id, local)` 直接本地无锁分配写入，跨 TSFN `.await` 安全迁移；
2. **共享去重表**：仅 `ModuleIndexTable::id_to_idx` 升级为并发无锁哈希表（如 `papaya::HashMap`）用于跨 worker 模块去重；
3. **收尾零拷贝合流**：`repair` 结束后收回 `Vec<ModuleShard>` 组装为只读 `ShardedModuleStore`（零数据搬移），再并行压平所有 worker 的 staged edges 写入本文设计的 `FrozenAdjacencyCsr`。
