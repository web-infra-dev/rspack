# Rspack ModuleGraph 扁平化核心数据结构与内存布局设计

> 本文档是 Rspack 扁平化与全阶段并发改造系列架构文档之一，聚焦**核心数据结构、内存布局、生命周期不变量与安全封装**。
>
> 配套文档：
> - 总执行方案与 Benchmark：[module-graph-flat-plan.md](./module-graph-flat-plan.md)
> - Make 阶段并发架构：[make-parallel-architecture.md](./make-parallel-architecture.md)
> - Seal 阶段并发架构：[seal-parallel-architecture.md](./seal-parallel-architecture.md)
> - 去 Webpack 硬隔离的流式流水线架构：[streaming-pipeline-architecture.md](./streaming-pipeline-architecture.md)
> - 公开 API 裁撤清单与流式替代模型：[streaming-pipeline-api-removals.md](./streaming-pipeline-api-removals.md)

---

## 一、现状结构性开销与设计目标

当前 Rspack 的 `ModuleGraph` 中，`DependencyId` 与 `ModuleGraphConnectionId` 已完成向稠密 `u32` 下标 + `PagedSlots` / `DenseIdOverlayMap` 的扁平化迁移，但仍存在四处核心结构性开销：
1. `ModuleIdentifier`（`Ustr`）仍是 `ModuleGraphData::{modules, module_graph_modules}` 及高频伴随表（`ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`、遍历 `visited` 集合等）中的哈希表键；
2. `ModuleGraphModule` 为每个模块单独堆分配两个 `FxHashSet<ModuleGraphConnectionId>`（`outgoing_connections` / `incoming_connections`），造成大量碎堆分配与遍历指针跳转；
3. 占比 95%+ 的 `NormalModule` 均以独立的 `Arc<dyn Module>` 堆对象存储，Seal 期每次读取 `build_meta`、`module_type`、`layer`、`factory_meta` 都要经历 `Arc` 指针追逐 + vtable 虚调用，且热字段与 `loaders` / `request` / `parser_and_generator` 等冷字段混排；
4. N-API 模块绑定（`crates/rspack_binding_api/src/module.rs:277`）仍依赖 10 处 `NonNull<dyn Module>` 裸指针桥接构建期与子图访问，并与 `Arc<dyn Module>` 强耦合。

**核心设计原则**（**零新增第三方 crate 依赖**，`parking_lot` 与 `smallvec` 已在 `crates/rspack_core/Cargo.toml` 中）：
- **单一 `Segment(256)` 物理页原语同时服务 Make 与 Seal**：`make` 期每 Worker 独占 `Box<Segment<T>>` 拿 `&mut` 写入、写满即冻结；`seal` 期基图冻结只读 `&`，各产出 Artifact 按同一 `ModuleIdx` / `Segment(256)` 切片并发 `&mut` 原地写；
- **零 `realloc`、零伪共享、`SegmentVec` 0 `unsafe`**：`SegmentVec<T>` 外层目录直接采用 `Box<[StealCell<Box<Segment<T>>>; 4096]>`（借 `Option<Box<_>>` niche 优化恰好 32 KB），段内采用 `[Option<T>; 256]` + `live: u16`（零 `MaybeUninit`、零 `UnsafeCell`、零 `seg_occupied` 位图、Rust 原生自动 `Drop`）；全仓仅构建期 JS 回调的 `ModuleBindingGuard::Owned` 局部作用域守卫保留极薄 `unsafe`；
- **不破坏确定性与增量回滚**：`ModuleIdx` 永不持久化、严禁用于影响产物结果的排序或哈希；Seal 临时段与 `make` 段物理隔离，`reset()` 整段丢弃。

### 仓库开发约束
- **Allocative 反射约束**：所有结构体中的定长数组类型必须使用整数字面量（如 `[Option<V>; 1024]`、`[StealCell<Box<Segment<T>>>; 4096]`、`[Option<T>; 256]`），不可在类型位置使用 `const` 常量名（参见 `crates/rspack_core/src/module_graph/rollback/paged_slots.rs:5`）；因为彻底去掉了 `AtomicPtr` 与 `MaybeUninit`，`Segment<T>` 与 `SegmentVec<T>` 可直接 `#[derive(Allocative)]` 开箱即用。

---

## 二、`ModuleIdx(u32)` 与 `StealCell` 分段容器 `SegmentAllocator` / `SegmentVec<T>`

- **规划落点**：
  - `crates/rspack_core/src/module_graph/segment_vec.rs`（`SegmentAllocator`、`OwnedSegSlotAllocator`、`Segment<T>`、`SegmentVec<T>`、`SegmentOverlayTable<V>`、`ModuleBitSet`、`default_prealloc_segments`）
  - `crates/rspack_core/src/module_graph/module_index.rs`（`ModuleIdx`、`ModuleIndexTable`、`SharedModuleIndexTable`）
  - 在 `crates/rspack_core/src/module_graph/mod.rs` 导出并 re-export。

### 2.1 紧凑连续 `ModuleIdx(u32)` 与统一页长

```rust
pub const MODULE_SEG_SHIFT: u32 = 8;
pub const MODULE_SEG_LEN: usize = 1 << MODULE_SEG_SHIFT; // 256
pub const MODULE_SEG_MASK: usize = MODULE_SEG_LEN - 1;
/// 4096 段 * 256 = 1,048,576 个模块；固定外层 spine 仅 4096 * 8B = 32 KB
pub const MODULE_MAX_SEGS: usize = 4096;
const _: () = assert!(MODULE_SEG_LEN == 256);
const _: () = assert!(MODULE_MAX_SEGS == 4096);

/// 近似稠密的连续 u32 索引: idx = (seg_id << 8) | offset
/// 可直接作为 CSR offsets、BitSet、DenseIdOverlayMap 下标，无需额外分片换算。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleIdx(pub u32);

impl ModuleIdx {
  #[inline]
  pub const fn from_parts(seg_id: u32, offset: u16) -> Self {
    debug_assert!((seg_id as usize) < MODULE_MAX_SEGS);
    debug_assert!((offset as usize) < MODULE_SEG_LEN);
    Self((seg_id << MODULE_SEG_SHIFT) | (offset as u32))
  }

  #[inline]
  pub const fn seg_id(self) -> usize {
    (self.0 >> MODULE_SEG_SHIFT) as usize
  }

  #[inline]
  pub const fn offset(self) -> usize {
    (self.0 as usize) & MODULE_SEG_MASK
  }
}

impl std::ops::Deref for ModuleIdx {
  type Target = u32;
  #[inline]
  fn deref(&self) -> &Self::Target {
    &self.0
  }
}
```

#### 统一 `SEG_LEN = 256` 下的跨表 OS 页对齐账本（2 万模块参考）

| 表 | 单元素目标大小 | 每段（256 个）字节数 | OS 页对齐（4K x86 / 16K Apple） | 2 万模块段数 |
| --- | --- | --- | --- | --- |
| `ModuleMeta`（热） | ~64 B | **16 KB** | 4 页 / **1 页** | ~79 段 |
| `NormalModuleData`（冷） | ~256 B | **64 KB** | 16 页 / **4 页** | ~79 段 |
| `ModuleGraphModule`（CSR 后） | ~64–96 B | **16–24 KB** | 对齐页边界 | ~79 段 |
| `ExportsInfo` 映射 | 4 B | **1 KB** | — | ~79 段 |

### 2.2 段级两态所有权：`SegmentAllocator`、`Vec<u32>` 空段表与 `OwnedSegSlotAllocator`

```rust
/// 全局段分配器（所有按 ModuleIdx 索引的表共享同一个 seg_id 空间与段级版本号）
/// 彻底删除原设计的 `empty_segs: [AtomicU64; 64]` 与 `seg_occupied: Box<[[u64; 4]; 4096]>`（立省 128 KB）：
/// - 空段分配改为 O(1) `Vec<u32>` pop/push，无需扫描 64 个 atomic word；
/// - 槽位占用直接由每段 `Segment<T>` 内的 `[Option<T>; 256]` + `live: u16` 表示（niche 优化 0 额外字节）。
pub struct SegmentAllocator {
  /// `make` 区间的「全空段（live == 0）」空闲栈（冷启动预分配空段，或 cutout 彻底删空的段）：
  /// 供并发多 Worker 在 repair 启动前或写满换段时 O(1) pop 独占（每 256 模块仅 1 次锁，摊销 < 0.1 ns）。
  empty_segs: parking_lot::Mutex<Vec<u32>>,
  /// 可选：记录 `0 < live < 256` 的半满旧段，仅在单线程小改动 Watch rebuild 时（直接持 `&mut spine`，无需 steal）
  /// 原地回填 `None` 空槽；并发多 Worker 路径绝不 steal 半满段，防止隐藏同段内未变更的父模块/lazy barrel。
  partial_segs: Vec<u32>,
  /// 段级版本号（4096 * 4B = 16 KB）：当整段被 cutout 清空复用或 Seal reset 时递增，防止 N-API Guard ABA。
  seg_generations: Box<[u32; 4096]>,
  /// 尚未分配过的最小 seg_id
  next_seg: AtomicU32,
  /// make 阶段结束后的段高水位；Seal 阶段临时模块（ConcatenatedModule）严格从 >= make_end_seg 分配，
  /// 不得从 make 的 empty_segs / partial_segs 领取，从而使 reset() 只需整段丢弃 >= make_end_seg。
  make_end_seg: u32,
  seal_mode: bool,
}

/// 单个 Worker 独占的空段句柄（纯顺序写入，零原子、零锁）
#[derive(Debug)]
pub struct OwnedSegSlotAllocator {
  pub seg_id: u32,
  pub seg_generation: u32,
  next_off: u16, // 0..256，独占全空段只需顺序递增，写到 256 即满
}
```

#### 段级两态生命周期流转（`WorkerOwned(&mut)` → `Frozen(&, 仅内部可变)`）
1. **领空段（`acquire_empty_seg`）**：
   - `make` 期：`empty_segs.lock().pop()` O(1) 领取一个全空段 `seg_id`；若空则 `next_seg.fetch_add(1, AcqRel)` 开启新段。
   - **并发硬规则**：并发多 Worker **只从 `empty_segs` 领全空段**（从不 `steal()` 含旧模块的已发布段）——因为 Watch `cutout` 后 `repair` 会立即并发读取未变更的父模块（`repair/mod.rs:43` → `process_dependencies.rs:50,92`）与未变更的 `lazy barrel`，而父模块极大概率就在被删文件的同一段内；若把半满段 `steal` 走会导致该段其他 255 个旧模块瞬间不可读。
   - **单线程小改动可选快路径**：若 Watch 改动极小（如 `< 64` 模块）走单线程 `&mut` rebuild，可直接持 `&mut spine` 对 `partial_segs` 调用 `try_write()` 原地回填 `None` 空槽（无需 `steal()`、连 1 个新段都不开）。
   - `Seal` 期（`seal_mode == true`）：不读 `empty_segs` / `partial_segs`，直接从 `next_seg`（`>= make_end_seg`）分配专属 Seal 段。
2. **段内独占写入（100% Safe Rust `&mut`，零原子、零锁）**：
   - Worker 独占持有该段的 `Box<Segment<T>>`，按 `next_off += 1` 写入 `slots[off] = Some(val)` 并递增 `live += 1`，Rust 借用检查器原生保证构建期 `&mut` 读写安全；
   - 取消/异常时只需将该槽置回 `None` 并递减 `live`（段尚未放回 `spine`，无并发可见性风险）。
3. **写满即冻结 = `make` 结束冻结（`spine` 并发期全程只读 `&spine`）**：
   - **路径 A（段写满 256 槽）**：并发 `make` 期 Worker 不碰 `spine`，直接把 `(seg_id, Box<Segment<T>>)` 放入自己的 `LocalShard::finished_segs`（`Box` 堆地址不变，N-API `Owned` 守卫照旧零拷贝），随即领下一空段；
   - **路径 B（`make` 阶段结束）**：单线程 `&mut` 收尾时，一次性将所有 Worker 的 `finished_segs` 与剩余未满尾段放回 `spine[seg_id] = StealCell::new(seg)`（2 万模块仅 ~80 次指针写入，< 1 µs）；
   - **冻结契约**：无论满段还是未满尾段，一旦归还 `spine` 即进入 `Frozen` 只读态——**直到下一次 `rebuild`（`cutout` / `reset`）之前，绝不再取出 `&mut`**；外部与 Seal 阶段全程零锁零原子 `&T` 直读（`spine[seg_id].try_read()`），极少数冻结后仍需追加的字段（如 `build_result().extend_build_assets`、`cached_source_sizes`）严格通过字段自身的安全内部可变性（`OnceLock` / `DashMap` / `RwLock`）完成。
4. **Watch `cutout` 空段回收与稀疏旧段整理**：
   - `cutout`（单线程，持有 `&mut`）将 `slots[off].take()` 置为 `None` 并递减 `seg.live -= 1`：
     - 若 `seg.live == 0`：**立即 `drop` 释放各表对应的 `Segment<T>` 内存归还 OS**，将 `spine[seg_id]` 置空（`StealCell::empty()`），递增 `seg_generations[seg_id]`，并把 `seg_id` 压入 `empty_segs` 供后续并发 Worker 独占复用；
     - 若 `0 < seg.live < 256`：保持 `Frozen` 只读留在 `spine`，记录进 `partial_segs`（供单线程小改动快路径或碎片统计，绝不放入 `empty_segs`）；
     - **防长跑 Watch 碎片膨胀**：单次小改动最多开 1 个新段（~80 KB）；若 dev server 连续数百次小改动导致 `partial_segs` 空闲率超阈值（如 `> 50%` 且 `> 32` 段），在单线程 `cutout` 间隙做一次轻量段整理即可，平时零开销。
5. **Seal 回滚（`reset_seal_segments`）**：
   - 增量 `rebuild` 执行 `reset()` 时，遍历 `seg_id in make_end_seg..next_seg`：置空 `spine[seg_id]` 自动整段释放 `Box<Segment<T>>`、递增 `seg_generations[seg_id]`、`next_seg.store(make_end_seg)`、`seal_mode = false`。

### 2.3 `SegmentVec<T>`（`StealCell` 固定外层目录 + `[Option<T>; 256]`，100% Safe Rust）

```rust
#[derive(Debug)] // + #[derive(Allocative)] 开箱即用
pub struct Segment<T> {
  /// 无需 MaybeUninit / UnsafeCell / 外部 seg_occupied 位图：
  /// ModuleMeta、NormalModuleData、Arc<dyn Module>、ModuleIdentifier、ModuleGraphModule
  /// 均含 NonNull 或 enum niche，Option<T> 额外内存开销严格为 0 字节；
  /// ExportsInfo(u32) 内部改用 NonMaxU32 同样保持 4 B 零膨胀；
  /// 使用 `[const { None }; 256]` 初始化，Drop 由 Rust 自动精确析构。
  pub slots: [Option<T>; 256],
  /// 当前段内存活槽位数量（0..=256），O(1) 判断满段与 cutout 归零整段释放
  pub live: u16,
}

#[derive(Debug)] // + #[derive(Allocative)] 开箱即用
pub struct SegmentVec<T> {
  /// 固定 32 KB 外层目录：StealCell<Box<Segment<T>>> 内部为 Option<Box<_>>，
  /// 借 NonNull niche 优化每槽恰好 8 B（4096 * 8 B = 32 KB），与 AtomicPtr 同体积但 0 unsafe！
  /// 并发 make 期间 spine 全程只读（&spine），Seal 临时段惰性不分配 normal_modules 64 KB 内存。
  spine: Box<[StealCell<Box<Segment<T>>>; 4096]>,
  /// 冷启动预分配但尚未被 Worker 领走的空段池（启动前单线程预先放入，Worker 按需 O(1) pop）
  prealloc_pool: parking_lot::Mutex<Vec<(u32, Box<Segment<T>>)>>,
}
```

*(扩展 `crates/rspack_core/src/utils/steal_cell.rs` 新增 2 个极简安全辅助方法：`StealCell::empty() -> Self { Self(None) }` 与 `StealCell::restore(&mut self, value: T)`。)*

**零 `unsafe` 的 4 个核心操作**：
- `preallocate_empty_segments(&mut self, seg_ids: &[u32])`：冷启动按「线程池大小 + `Meta.last_module_count`」一次性预分配空 `Box<Segment<T>>` 放入 `prealloc_pool`（仅对稠密表调用，稀疏表 `other_modules` 与 Seal 段惰性分配）；
- `take_or_new_segment(&self, seg_id: u32) -> Box<Segment<T>>`：Worker 凭 `acquire_empty_seg` 拿到的唯一 `seg_id` 从 `prealloc_pool` 取出预分配空段（或新建 `Box::new(Segment::empty())`），直接拥有完整所有权；
- `restore_frozen_segment(&mut self, seg_id: usize, seg: Box<Segment<T>>)`：`make` 结束（单线程 `&mut`）将 Worker 写满或收尾的 `Box<Segment<T>>` 一次性放回 `spine[seg_id]`，从此冻结只读直到 `cutout`/`reset`；
- `get(&self, idx: ModuleIdx) -> Option<&T>`：`self.spine[idx.seg_id()].try_read()?.slots[idx.offset()].as_ref()`——**100% Safe Rust、零锁、零原子、零裸指针**，仅 2 条位运算 + 2 次解引用。

### 2.4 按线程池大小 + 持久化缓存 Hint 预分配 Segment

冷启动即使没有持久化缓存（`last_module_count == None`），也按线程池 / Worker 池大小预分配初始空段，避免启动瞬间多个 Worker 争抢 `next_seg` 并在热路径上集中触发大页堆分配：

```rust
/// 计算主 Compilation 启动时的预分配 segment 数量：
/// - 下界为线程池 / Worker 池大小（无缓存冷启动也能保证每 Worker 启动即有专属空段）；
/// - 有持久化缓存 hint 时取 `max(pool_segs, ceil(last_module_count * 1.1 / 256))`；
/// - ModuleExecutor 临时子图不走此函数，固定按 1 段（或按需）初始化，避免小编译过分配。
pub fn default_prealloc_segments(
  last_module_count_hint: Option<u32>,
  worker_count: Option<usize>,
) -> usize {
  let pool_segs = worker_count
    .unwrap_or_else(|| {
      #[cfg(target_family = "wasm")]
      {
        1
      }
      #[cfg(not(target_family = "wasm"))]
      {
        tokio::runtime::Handle::try_current()
          .map(|h| h.metrics().num_workers())
          .unwrap_or_else(|_| {
            std::thread::available_parallelism()
              .map(std::num::NonZeroUsize::get)
              .unwrap_or(1)
          })
      }
    })
    .clamp(1, 64);

  let hint_segs = last_module_count_hint
    .map(|c| {
      let padded = (c.min(1_000_000) as usize).saturating_mul(11) / 10;
      padded.div_ceil(MODULE_SEG_LEN)
    })
    .unwrap_or(0);

  pool_segs.max(hint_segs).min(MODULE_MAX_SEGS / 2)
}
```

- **两层预分配**：
  1. **逻辑预留（`SegmentAllocator::preallocate_segments(count)`）**：初始化阶段将 `next_seg` 推进至 `count`，并把 `0..count` 压入 `empty_segs: Mutex<Vec<u32>>`。后续并发 `make` 启动时，`W` 个 Worker 可直接 1:1 领走初始独占空段，零启动竞争。
  2. **物理空段预分配（仅稠密表）**：对必定高频写入的稠密表预先分配 `count` 个空 `Box<Segment<T>>` 放入 `prealloc_pool`——包括 `idx_to_id`、`SegmentModuleStore::metas`、`SegmentModuleStore::modules`（Phase B 为 `normal_modules`）、`ModuleGraphData::module_graph_modules` 的 `base`；**不对 `other_modules`（< 5%）与 Seal 临时段预分配**。
- **内存开销与小项目边界**：
  - 典型 8–16 核机器无缓存冷启动预分配 8–16 段：`metas`（128–256 KB）+ `normal_modules`（0.5–1 MB）+ `module_graph_modules`（128–256 KB），合计仅 **~0.8–1.5 MB**；
  - 若小项目实际未用到全部预分配空段，`make` 结束时未领用的空段继续留在 `empty_segs` / `prealloc_pool` 中供后续 `rebuild` 使用，`FrozenAdjacencyCsr::node_count` 按**实际最高非空段 `(highest_non_empty_make_seg + 1) * MODULE_SEG_LEN`**（不超过 `make_end_seg * MODULE_SEG_LEN`）计算，避免小项目浪费 CSR `offsets`；
  - `ModuleExecutor` 临时子图固定只预分配 `1` 段（或按需惰性分配），不受主线程池大小影响。

### 2.5 `SegmentOverlayTable<V>` 与 `ModuleBitSet`

- **`SegmentOverlayTable<V>`**（替代 `OverlayMap<ModuleIdentifier, ModuleGraphModule>`）：
  - 字段：`base: SegmentVec<V>`（持久化 `make` 段）、`overlay: Option<FxHashMap<ModuleIdx, OverlayValue<V>>>`（或 `DenseIdOverlayMap<ModuleIdx, V>`）、`checkpointed: bool`。
  - Seal 期修改已有模块（`seg_id < make_end_seg`，如 `code_splitter` 写 `depth`/`pre_order_index`、`SideEffectsFlagPlugin` 改边）按需写入 `overlay`；
  - Seal 期新增 `ConcatenatedModule`（`seg_id >= make_end_seg`）直接写入 Seal 段（或 `overlay`），`reset()` 一键清空 `overlay` 并整段释放 `>= make_end_seg`。
- **`ModuleBitSet`**：
  - 结构：`words: Vec<u64>`（并发写场景可对应 `AtomicModuleBitSet { words: Vec<AtomicU64> }`）。
  - 因为 `ModuleIdx` 天然是紧凑 `0..max_idx`（无高 8 位稀疏前缀），**无论是跨 rebuild 的 `AsyncModulesArtifact` / `ImportedByDeferModulesArtifact`，还是单次 Seal 的 `visited` / `CodeSplitter::available_modules` / `FrozenAdjacencyCsr::{modified_out, modified_in}`，全部共用同一套位图原语**。

### 2.6 `ModuleIndexTable` 与 5 大关键不变量

```rust
pub struct ModuleIndexTable {
  pub allocator: SegmentAllocator,
  id_to_idx: IdentifierMap<ModuleIdx>, // 并发 make 阶段升级为并发无锁表（如 papaya::HashMap）
  /// 反向查表：ModuleIdx -> ModuleIdentifier，存进 SegmentVec 实现 O(1) 无搬迁反查
  idx_to_id: SegmentVec<ModuleIdentifier>,
  /// 单线程阶段持有的默认独占空段（并发 make 改为每个 Tokio Worker 各自持有）
  active_seg: Option<OwnedSegSlotAllocator>,
}

pub type SharedModuleIndexTable = Arc<RwLock<ModuleIndexTable>>;
```

必须守住的 5 个关键不变量：
1. **整段回收防 ABA（Watch `cutout` 契约）**：
   - `cutout` 删除模块 `idx` 时，**必须同步清空所有按 `ModuleIdx` 索引的伴随表在该 `idx` 上的状态**（`ModuleIndexTable::id_to_idx`、`SegmentModuleStore`、`ModuleGraphModule`、`ExportsInfoArtifact::module_exports_info`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`）；当整段 `live` 计数归零时递增 `seg_generations[seg_id]` 并归还 `empty_segs`，确保新段复用该 `seg_id` 时无旧状态残留且旧 N-API Guard 自动失效。
2. **Seal 段与 `make` 段严格隔离**：
   - `ModuleConcatenationPlugin`（`crates/rspack_plugin_javascript/src/plugin/module_concatenation_plugin.rs:2121`）新增的临时 `ConcatenatedModule` 仅在 `seal_mode == true` 下从 `seg_id >= make_end_seg` 分配；`reset()` 整段丢弃并递增对应 `seg_generations`、同步从 `id_to_idx` 移除对应条目，绝不泄漏到下一轮 `make`。
3. **确定性禁令**：
   - `ModuleIdx` 受段分配顺序与空段复用影响，**严禁**用于模块 ID 分配、chunk 排序或 Hash 计算（排序仍按 `ModuleIdentifier` / AST 依赖顺序 / `pre_order_index`）。
4. **`SharedModuleIndexTable` 共享与 `ModuleExecutor` 隔离**：
   - 主 `Compilation` 在 `Compilation::new`（`crates/rspack_core/src/compilation/mod.rs`）创建一份 `SharedModuleIndexTable`（按 `default_prealloc_segments(last_module_count_hint, None)` 预分配初始空段），注入 `build_module_graph_artifact.module_graph`、`exports_info_artifact`、`async_modules_artifact`、`imported_by_defer_modules_artifact`；`IncrementalArtifacts::recover`（`crates/rspack_core/src/artifacts/incremental_artifacts.rs`）跨 rebuild 保持共享同一句柄。
   - `ModuleExecutor`（`crates/rspack_core/src/compilation/build_module_graph/module_executor/mod.rs:61-75`）在 `ModuleExecutor::default()` 中创建独立的 `SharedModuleIndexTable`（固定仅预分配 `1` 段），与主 `Compiler` 编号空间 100% 隔离。
5. **持久化缓存容量提示（绝不持久化 `ModuleIdx`）**：
   - 涉及文件：`crates/rspack_core/src/compiler/mod.rs`（`struct Meta` 第 36 行、`store_cache_metadata` 第 244 行、`build_inner` 第 277 行）。
   - 扩展 `Meta` 增加 `last_module_count: u32`、`last_connection_count: u32`，读取时 clamp（如 `min(1_000_000)` / `min(4_000_000)`），与 Tokio 线程池大小共同通过 `default_prealloc_segments` 决定冷启动初始段数，并预分配 `id_to_idx` 与 `PagedSlots` 容量。

---

## 三、`Module` 热冷拆分（SoA）与双态 N-API 安全 Guard

对照 `crates/rspack_core/src/normal_module.rs:84-126` 与全仓约 15 个 `impl Module` 类型（`NormalModule` 占 95%+），将 `ModuleGraphData::modules` 改造为可由 `Arc<RwLock<SegmentModuleStore>>` 共享的 **`SegmentModuleStore`**。由于整个 `make` 阶段 `build_module_graph_artifact` 本身被 `StealCell` 独占（`crates/rspack_binding_api/src/compilation/mod.rs:64`），外部不可读 `ModuleGraph`，因此**彻底不需要每槽 `SlotState` 状态机**。

### 3.1 `ModuleMeta`、`SegmentModuleStore` 与 `WorkerModuleSegments`

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleKindTag {
  Normal,
  Other,
}

/// 紧凑热元数据（目标 <= 64B，单 16KB 段恰好容纳 256 个）：
/// Seal 高频遍历直读，零 vtable、零 Arc 解引用、不因防伪共享做无谓 padding。
#[derive(Debug, Clone)]
pub struct ModuleMeta {
  pub identifier: ModuleIdentifier,
  pub module_type: ModuleType,
  pub layer: Option<ModuleLayer>,
  pub kind: ModuleKindTag,
  pub build_meta: BuildMeta,
  pub factory_meta: FactoryMetaStore,
  pub has_top_level_await: bool,
  pub side_effect_free_declared: Option<bool>,
  pub side_effect_free_analyzed: Option<bool>,
}

/// 基于统一 ModuleIdx = (seg_id << 8 | off) 坐标的冻结态 SoA 模块仓库：
/// 段一旦交还此仓库，直到下一次 rebuild（cutout / reset）均保持只读，仅允许字段级内部可变性。
pub struct SegmentModuleStore {
  /// 1. 通用热元数据（每段 16 KB）
  pub metas: SegmentVec<ModuleMeta>,

  // --- Phase A（Step 2 ~ Step 4，零破坏外部插件，先拿 80% 遍历与缓存收益）---
  pub modules: SegmentVec<ModuleRef>,

  // --- Phase B（Step 5，Worker 独占构建 + 彻底消除 95%+ NormalModule 的 Arc<dyn Module> 与 N-API 裸指针）---
  // /// 2. NormalModule 冷/专属数据（每段 64 KB；Seal 临时段惰性不分配，零浪费）
  // pub normal_modules: SegmentVec<NormalModuleData>,
  // /// 3. 外部 / 特殊模块（< 5%，仅含 Other 模块的段才惰性分配）
  // pub other_modules: SegmentVec<Arc<dyn Module>>,
}

/// Worker 独占的构建期段载体（纯 owned Box<Segment<T>>）：
/// Rust 侧全流程直接拿 &mut 读写，借用检查器原生保证并发安全；
/// 写满 256 槽或 make 结束时整体交还 SegmentModuleStore 冻结。
pub struct WorkerModuleSegments {
  pub alloc: OwnedSegSlotAllocator,
  pub metas: Box<Segment<ModuleMeta>>,
  pub normal_modules: Box<Segment<NormalModuleData>>,
  pub other_modules: Option<Box<Segment<Arc<dyn Module>>>>,
}
```

- **Phase A → Phase B 平滑演进**：
  - **Phase A**：维护 `metas: SegmentVec<ModuleMeta>` + `modules: SegmentVec<ModuleRef>`；热点 Seal Pass 直读 `module_meta_by_idx(idx)`，对外 `&ModuleRef` API 与全部外部插件 100% 兼容。
  - **Phase B**：拆分 `NormalModule` 为 `ModuleMeta` + `NormalModuleData`，移除 95%+ 模块的 `Arc<dyn Module>` 堆分配与虚表；查询接口升级为轻量值类型 `ModuleView<'a>`（`Normal(&'a ModuleMeta, &'a NormalModuleData)` / `Other(&'a ModuleMeta, &'a dyn Module)`），适配 `rspack_binding_api` 与 `rspack_stats`。

### 3.2 双态 N-API 安全封装：`ModuleBindingGuard`

```rust
/// 构建期 JS 回调（buildModule / JS Loader / succeedModule）作用域内指向 Worker 独占段槽位的内部裸指针：
/// `Box<Segment<T>>` 堆地址固定，零拷贝（无需 take/放回 NormalModuleData），
/// 全部 unsafe 封装在 `Owned` 守卫内部。
pub(crate) enum ScopedModulePtr {
  Normal {
    meta: NonNull<ModuleMeta>,
    data: NonNull<NormalModuleData>,
  },
  Other {
    meta: NonNull<ModuleMeta>,
    module: NonNull<dyn Module>,
  },
}

/// 冻结态只读 Guard（由 `ModuleGraph` 统一提供，经 `StealCell::try_read` 100% Safe Rust 直读，0 裸指针）：
/// 必须持 `Weak` 防止 JS 插件缓存 Module 对象钉死旧整图内存；
/// 读时通过 `RwLock::read()` + `seg_generation`（若启用单线程 `partial_segs` 原地回填则再加 8 B `identifier` 判等）防 UAF 与 ABA。
#[derive(Clone)]
pub struct ReadOnlyModuleGuard {
  pub(crate) store: Weak<RwLock<SegmentModuleStore>>,
  pub idx: ModuleIdx,
  pub seg_generation: u32,
  pub identifier: ModuleIdentifier,
}

/// N-API 侧双态安全模块句柄（取代全仓 10 处散落的 `ModulePointer` / `NonNull<dyn Module>`）：
#[derive(Clone)]
pub enum ModuleBindingGuard {
  /// 1. 构建期独占可变态（仅 buildModule / JS Loader / Parallel Worker / succeedModule 4 处）：
  /// - 进入 `.await` JS 前 Rust 创建 `Arc<RwLock<Option<ScopedModulePtr>>>`（零拷贝原地指向段内槽位），
  ///   回调返回或 unwind 时 RAII 写锁将其置为 `None`（确保在途 JS 调用完成后 Rust 才恢复 `&mut`）；
  /// - 若 JS 插件把该对象缓存到回调外再读，写操作被直接拦截，读操作自动无缝回退到 `fallback`（段冻结后只读）。
  Owned {
    scope: Weak<RwLock<Option<ScopedModulePtr>>>,
    fallback: ReadOnlyModuleGuard,
  },
  /// 2. 冻结只读态（段写满或 make 结束移交 `SegmentModuleStore` 后的全部只读场景，含子图 `ModuleExecutor`）
  ReadOnly(ReadOnlyModuleGuard),
}
```

- **收敛全仓 10 处裸指针**：统一替换 `crates/rspack_binding_api/src/module.rs:277` 的 `ModulePointer` 及全部 10 处调用（`interceptor.rs:1301,1322,1341`、`js_loader/context.rs:565,567`、`raw_module/mod.rs:927`、`raw_lazy_compilation.rs:55`、`raw_circular_dependency.rs:156`、`raw_ids.rs:66`）为 `ModuleBindingGuard`。
- **构建可见性兼容**：对外常规只读接口 `module_by_idx` / `module_by_identifier` 天然只读取已发布至 `SegmentModuleStore` 的冻结段（对构建中尚未发布的段返回 `None`），100% 兼容既有以 `module_by_identifier().is_some()` 判断模块构建完成的逻辑（如 `repair/add.rs:76-79`、`graph_updater/mod.rs:38,51`）。

---

## 四、`ModuleGraphData`、邻接表与冻结态双向 CSR

涉及文件：
- `crates/rspack_core/src/module_graph/mod.rs`
- `crates/rspack_core/src/module_graph/module.rs`
- `crates/rspack_core/src/module_graph/connection.rs`
- `crates/rspack_core/src/module_graph/internal.rs`

### 4.1 结构体改造清单

| 组件 / 字段 | 现状 | 改造后 | 说明 |
| --- | --- | --- | --- |
| `ModuleGraphData::module_index_table` | 无 | `SharedModuleIndexTable` | 统一持有 `SegmentAllocator` 与 `id <-> idx` 双向映射 |
| `ModuleGraphData::modules` | `RollbackMap<ModuleIdentifier, ModuleRef, ...>` | `SegmentModuleStore` | `StealCell` 分段 `SegmentVec`（0 `unsafe`）；满段只读冻结；Seal 段 `reset()` 整段释放；热点字段零 vtable |
| `ModuleGraphData::module_graph_modules` | `OverlayMap<ModuleIdentifier, ModuleGraphModule, ...>` | `SegmentOverlayTable<ModuleGraphModule>` | 共享同一 `ModuleIdx` 坐标，消除双层哈希查表 |
| `ModuleGraphConnection` | 仅存 `module_identifier` / `original_module_identifier` | 增加 `module_idx: ModuleIdx`、`original_module_idx: Option<ModuleIdx>` | 图遍历直接拿 `ModuleIdx` 跳转，彻底跳过 `id_to_idx` |
| `ModuleGraphModule` 邻接表 | `FxHashSet<ModuleGraphConnectionId>` × 2 | `CompactConnectionSet`（`<= 32` 内联 `SmallVec<[ModuleGraphConnectionId; 4]>`，`> 32` 升级 `FxHashSet` 防超高入度模块 `cutout` 退化）+ 冻结态 `FrozenAdjacencyCsr` | 消除 95%+ 模块的 `2 * N` 碎堆哈希表 |
| `ModuleGraphData::frozen_adjacency` | 无 | `Option<FrozenAdjacencyCsr>` | 在 `finish_module_graph_pass` 后**无条件**构建，`reset()` 时清空 |
| `dependencies` / `connections` / `dependency_id_to_*` | 已有 `PagedSlots` / `DenseIdOverlayMap` | 保留不变，补 `with_flat_capacity` 预分配 | 与 `SegmentVec` 预分配风格统一 |

### 4.2 冻结态双向 CSR（直接按 `ModuleIdx` 索引，零换算）

```rust
#[derive(Debug, Default)]
pub struct FrozenAdjacencyCsr {
  /// = (highest_non_empty_make_seg + 1) * MODULE_SEG_LEN（不超过 make_end_seg * MODULE_SEG_LEN），
  /// 既覆盖全部活跃 make 节点，又避免小项目为未用到的预分配尾段浪费 offsets 空间。
  pub node_count: usize,
  pub out_offsets: Vec<u32>,                    // len = node_count + 1
  pub out_edges: Vec<ModuleGraphConnectionId>,  // 节点 idx 的出边: out_edges[out_offsets[idx]..out_offsets[idx + 1]]
  pub in_offsets: Vec<u32>,                     // len = node_count + 1
  pub in_edges: Vec<ModuleGraphConnectionId>,   // 节点 idx 的入边: in_edges[in_offsets[idx]..in_offsets[idx + 1]]
  /// Seal 期发生过邻接表增删的少量节点（直接按 ModuleIdx 索引），读取时回退到 overlay；
  /// Seal 期新增的 ConcatenatedModule（idx.0 >= make_end_seg * MODULE_SEG_LEN >= node_count）天然越界自动回退到 overlay。
  pub modified_out: ModuleBitSet,
  pub modified_in: ModuleBitSet,
}
```

### 4.3 CSR 冻结时机与全量图修改入口（避坑清单）

1. **无条件冻结**：
   - 现有 `module_graph.checkpoint()` 在 `crates/rspack_core/src/compilation/build_module_graph/pass.rs:96-104` 仅在开启 `IncrementalPasses::BUILD_MODULE_GRAPH` 时调用。
   - **`module_graph.freeze_adjacency()` 必须在 `run_build_module_graph_phase` 的 `finish_module_graph_pass(compilation).await?` 之后无条件调用**（同时将 `allocator` 切换为 `seal_mode = true` 并记录 `make_end_seg`），确保生产模式冷构建同样走 CSR。
   - 构建 CSR 时，每个节点的出边/入边切片按 `ModuleGraphConnectionId` 排序，保证下游 100% 确定性。
   - `ModuleGraph::reset()` 清空 `frozen_adjacency = None`、调用 `reset_seal_segments()` 整段丢弃 `>= make_end_seg` 的临时模块，并 reset 各 overlay。
2. **必须同步 `ModuleIdx` 与 CSR 脏标记的全部图修改入口**：
   - `add_module_graph_module`（`module_graph/mod.rs:468`）：`make` 期从 Worker 独占空段顺序分配；`seal_mode == true` 时从 Seal 段分配。
   - `add_module`（`module_graph/mod.rs:602`）：查 `get_idx`（若尚无则分配），同步写入 `ModuleMeta` 与 `ModuleRef`（Phase B 拆入 `normal_modules` / `other_modules`）。
   - `set_resolved_module`（`module_graph/mod.rs:768`）：填充 `ModuleGraphConnection::{module_idx, original_module_idx}`；冻结态下标脏。
   - `do_update_module`（`module_graph/mod.rs:1128`，`SideEffectsFlagPlugin`）：更新 `connection.module_idx`，对旧/新目标节点标 `modified_in`。
   - `move_module_connections`（`module_graph/mod.rs:512`）：更新 `original_module_idx` / `module_idx`，对 `old_module`、`new_module` 标 `modified_out` / `modified_in`。
   - `batch_copy_connections`（`module_graph/mod.rs:923`，`ModuleConcatenationPlugin`）：更新 `original_module_idx`，对源标 `modified_out`、对目标标 `modified_in`。
   - `batch_set_connections_original_module`（`module_graph/mod.rs:1206`）：同步更新 `original_module_idx`。
   - `batch_set_connections_module`（`module_graph/mod.rs:1218`）：同步更新 `module_idx`。
   - `batch_add_connections`（`module_graph/mod.rs:1230`）与 `batch_remove_connections`（`module_graph/mod.rs:1254`）：按非空 `outgoings`/`incomings` 标脏。
   - `revoke_dependency` / `revoke_module`（`module_graph/mod.rs:369, 430`）：在 `cutout` 阶段将 `slots[off]` 置为 `None`（`live -= 1`）并同步清空伴随 Artifact 中对应 `idx` 的状态；若 `live == 0` 则整段释放并压回 `empty_segs`。
3. **对外兼容与内部高速接口**：
   - 保留全部 `&ModuleIdentifier` 公开方法（内部查一次 `module_idx(id)` 转发）；
   - 新增内部高速接口：`module_idx`、`module_id_by_idx`、`module_meta_by_idx`、`module_by_idx`、`module_graph_module_by_idx`、`outgoing_connection_ids_by_idx`（未标脏且 `idx < node_count` 直返 `&[ModuleGraphConnectionId]` CSR 切片）、`incoming_connection_ids_by_idx`、`get_outgoing_connections_by_idx`、`get_incoming_connections_by_idx`。
4. **内存统计更新**：
   - 扩展 `ModuleGraph::dense_storage_stats()`（`crates/rspack_core/src/module_graph/mod.rs:216`）与 `xtask/benchmark/examples/module_graph_rebuild_memory.rs`，统计 `modules`（含 `metas` / `normal_modules` / `other_modules` 活跃段数与字节数）、`module_graph_modules`、`frozen_adjacency`。

---

## 五、高频伴随 Artifact 扁平化与 `PagedSlots` 补齐

### 5.1 `PagedSlots` / `DenseIdOverlayMap` 补齐
- `crates/rspack_core/src/module_graph/rollback/paged_slots.rs`：新增 `with_flat_capacity(cap: usize)`（仅 `Vec::with_capacity`，保持 `len == 0` 防误触发 `demote_flat`）、`live_len()`、`iter_mut()`、`par_iter()`、`par_iter_mut()`。
- `crates/rspack_core/src/module_graph/rollback/dense_id_overlay_map.rs`：新增 `with_flat_capacity(cap: usize)`、`len()`、`iter()`、`has_checkpoint()`、`par_iter_mut()`（若已 `checkpoint()`，先将未物化的 `base` 存活项物化进 `overlay` 后并行可变迭代，满足 `ExportsInfoArtifact::reset_all_exports_info_used()`）。

### 5.2 `ExportsInfoArtifact`（`crates/rspack_core/src/artifacts/exports_info_artifact.rs`）
- **前置修复：`ExportsInfo(u32)` 改为 per-Artifact 0-based 分配**：
  - 现状：`crates/rspack_core/src/exports/exports_info.rs:11-16` 使用全局静态 `NEXT_EXPORTS_INFO_UKEY: AtomicU32`。
  - 改造：
    1. 为 `ExportsInfo(u32)` 实现 `From<u32>` 与 `Deref<Target = u32>`；
    2. 在 `ExportsInfoArtifact` 新增 `pub fn alloc_exports_info(&mut self) -> ExportsInfoData`（按 `DenseIdOverlayMap::next_index()` 从 0 分配）；
    3. 全仓仅 2 处调用 `ExportsInfoData::default()`：`crates/rspack_core/src/artifacts/exports_info_artifact.rs:34` 与 `crates/rspack_plugin_javascript/src/plugin/flag_dependency_exports_plugin.rs:704`（该处已持有 `&mut ExportsInfoArtifact`）；
    4. `checkpoint()`（`crates/rspack_core/src/compilation/finish_modules/mod.rs:30`）后新分配的 `ExportsInfo` 落入 overlay，`reset()` 时 `next_index()` 自动回退到 base 边界。
- **存储扁平化**：
  - `module_index_table: SharedModuleIndexTable`
  - `module_exports_info: SegmentVec<ExportsInfo>`（或 `DenseIdOverlayMap<ModuleIdx, ExportsInfo>`，与 `ModuleIdx` 同坐标，Watch `cutout` 同步清除被删 `idx`，`reset()` 整段丢弃 `>= make_end_seg`）
  - `exports_info_map: DenseIdOverlayMap<ExportsInfo, ExportsInfoData>`（替代 `RollbackAtomMap`，dev 模式消除 `checkpoint()` 整表 `HashMap::clone()`；prod 模式 `reset_all_exports_info_used()` 走 `par_iter_mut()`）。
- **新增高速接口**：`get_exports_info_by_idx`、`get_exports_info_optional_by_idx`、`get_exports_info_data_by_idx`、`get_exports_info_data_mut_by_idx`、`set_exports_info_by_idx`。

### 5.3 `AsyncModulesArtifact` 与 `ImportedByDeferModulesArtifact`
- 涉及文件：`crates/rspack_core/src/artifacts/async_modules_artifact.rs`、`crates/rspack_core/src/artifacts/imported_by_defer_modules_artifact.rs`。
- 内部由 `IdentifierSet` 改为 `{ bits: ModuleBitSet, module_index_table: SharedModuleIndexTable }`；Watch `cutout` 同步清零被删 `idx` 的 bit，Seal `reset()` 同步截断 `>= make_end_seg * 256`；暴露零开销 `*_idx` 方法与兼容的 `&ModuleIdentifier` 方法。

### 5.4 Per-Module Seal Artifact 统一坐标扩展（服务 Seal 阶段并发）
在 `ModuleIdx` + `Segment(256)` 坐标基础上，Seal 阶段各类 per-module 产出表（`ChunkGraphModule`、`ModuleIds`、`CgmHash`、`CodeGenerationResults`、`CgmRuntimeRequirements`、`SideEffectsState`、`DependenciesDiagnostics`）均可采用按 `ModuleIdx` 对齐的扁平数组或 `SegmentVec`，天然支持按段 `par_chunks_mut(256)` 原地无锁并发写入（详见 [seal-parallel-architecture.md](./seal-parallel-architecture.md)）。
