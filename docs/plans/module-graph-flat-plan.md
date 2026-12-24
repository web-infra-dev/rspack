# Rspack ModuleGraph 扁平化与双层 Bitset SegmentVec SoA 改造 PoC 执行方案

> 本文档为独立可执行方案，包含背景、精确的源码落点、双层 Bitset `SegmentVec` + `ModuleMeta`/`NormalModuleData` SoA 架构设计与不变量、分步实施清单、验证命令，以及基于 `rspack-ecosystem-benchmark` 与仓内微基准的对比评测流程。

---

## 一、目标、范围与约束

### 1.1 背景与目标
当前 Rspack 的 `ModuleGraph` 中，`DependencyId` 与 `ModuleGraphConnectionId` 已完成向稠密 `u32` 下标 + `PagedSlots` / `DenseIdOverlayMap` 的扁平化迁移，但仍存在五处核心结构性开销：
1. `ModuleIdentifier`（`Ustr`）仍是 `ModuleGraphData::{modules, module_graph_modules}` 及高频伴随表（`ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`、遍历 `visited` 集合等）中的哈希表键；
2. `ModuleGraphModule` 为每个模块单独堆分配两个 `FxHashSet<ModuleGraphConnectionId>`（`outgoing_connections` / `incoming_connections`），造成大量碎堆分配与遍历指针跳转；
3. 占比 95%+ 的 `NormalModule` 均以独立的 `Arc<dyn Module>` 堆对象存储，Seal 期每次读取 `build_meta`、`module_type`、`layer`、`factory_meta` 都要经历 `Arc` 指针追逐 + vtable 虚调用，且热字段与 `loaders` / `request` / `parser_and_generator` 等冷字段混排；
4. `BuildInfo`（`crates/rspack_core/src/module.rs:473`）内联体积高达 **~950–1,050 B**（`Snapshot` 未 Box 占 ~350–400 B、`LoaderDependencies` 4 个 HashSet 占 128 B、大量互斥/冷字段散落），且 `assets: BindingCell<FreezeLock<CompilationAssets>>` 默认急分配导致每个模块空壳即多出 **3 次堆分配**；
5. N-API 模块绑定（`crates/rspack_binding_api/src/module.rs:277`）仍依赖 10 处 `NonNull<dyn Module>` 裸指针桥接构建期与子图访问，并与 `Arc<dyn Module>` 强耦合。

**本阶段目标**（**零新增第三方 crate 依赖**，`parking_lot` 与 `smallvec` 已在 `crates/rspack_core/Cargo.toml` 中）：
1. **双层 Bitset `SegmentVec<T>`（单原语同时解决并发分片、零重分配、紧凑 `0..N` ID、满段冻结与空页回收）**：
   - 统一 `SEG_LEN = 256`（`idx = (seg_id << 8) | off`），跨表对齐 OS 物理页（x86 4 KB / Apple Silicon 16 KB）；
   - 全局 `avail_segs` Bitset（仅 512 B）管理「有空位且空闲」的 segment 租约，段内 `occupied: [u64; 4]`（32 B）管理槽位占用；写满即冻结为永久只读，不再参与写入；
   - Seal 期临时 `ConcatenatedModule` 独立从 `seg_id >= make_end_seg` 分配，`reset()` 直接整段丢弃，零 `undo_stack`；
2. **`Module` 热冷拆分（SoA）+ Factorize 提前入图 + 统一 N-API 安全 Guard**：
   - 将模块拆分为紧凑热元数据 `ModuleMeta` + `NormalModuleData`（无 `Arc<dyn Module>`）+ 外部/特殊模块 `Arc<dyn Module>`（按 Phase A 热投影 → Phase B 彻底去 `NormalModule` 的 `Arc` 两步平滑落地）；
   - Phase B 将模块写入提前到 `Factorize` 成功即占槽入图，通过槽级原子状态机 `SlotState` + 唯一写句柄 `BuildingModuleHandle` 把 `unsafe` 100% 封死在 `SegmentModuleStore` 内部，并让 N-API 侧 10 处裸指针全部收敛为统一的 `ModuleStoreGuard`（`Weak<RwLock<SegmentModuleStore>> + ModuleIdx + generation`）；
3. **双向 CSR 邻接表与高频伴随表扁平化**：在 `finish_module_graph_pass` 后无条件构建冻结态双向 CSR（直接按 `ModuleIdx(0..N)` 下标访问，无需任何分片映射换算），同步扁平化 `ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`，并将 4 个最热 Seal Pass 切入 `ModuleIdx` + `ModuleMeta` + CSR 内层循环；
4. **`BuildInfo` 折叠瘦身（`JsHotBuildInfo` Inline）**：将 `BuildInfo` 内联壳从 ~1 KB 压到 ~176–192 B、消除空壳默认 3 次 `assets` 堆分配，并让占比 90%+ 的 TS/JS 热字段及 Asset/JSON 直接 inline（零额外 Box 堆分配）；
5. **线程池大小 + 持久化缓存容量预分配**：冷启动时按 Tokio 线程池 / Worker 池大小（与 `Compiler/metadata` 中记录的 `last_module_count` 缓存 hint 取较大值）预分配初始 segment，消除启动瞬间的 `next_seg` 竞争与冷段堆分配（`ModuleExecutor` 临时子图仅预分配 1 段，且绝不持久化 `ModuleIdx` 本身）。

### 1.2 非目标（本阶段不做）
- 本 PoC 阶段暂不重写 `make` 阶段 `TaskLoop` 为多线程并发写图（但 `SegmentAllocator`、`SegmentVec<T>` 与 `SegLease` 均原生按并发无锁写入设计，完成后可直接接入固定 Tokio Async Worker 池）；
- Phase A 不破坏对外 `&ModuleIdentifier` 公开方法签名及 `rspack_binding_api` 行为；
- 不将 `ModuleIdx` 写入持久化缓存文件。

### 1.3 仓库开发约束
- **Allocative 反射约束**：所有结构体中的定长数组类型必须使用整数字面量（如 `[Option<V>; 1024]`、`[AtomicPtr<Segment<T>>; 4096]`、`[UnsafeCell<MaybeUninit<T>>; 256]`、`[AtomicU64; 64]`），不可在类型位置使用 `const` 常量名（参见 `crates/rspack_core/src/module_graph/rollback/paged_slots.rs:5`）。
- **测试规范**（见 `AGENTS.md`）：不在普通源码改动中新增散落的 crate 内联 `#[test]` 单元测试，优先复用现有 Rust 测试套件与 `tests/rspack-test/` 集成用例；仅在必要时沿用 `rollback/` 现有数据结构测试模式。
- **构建后再测**：修改 Rust 代码后，运行 JS 测试前必须先 `pnpm run build:binding:dev`（或 `pnpm run build:cli:dev`）；运行性能基准前必须先 `pnpm run build:cli:release`。

---

## 二、数据结构与架构设计

### 2.1 `ModuleIdx(u32)` 与双层 Bitset `SegmentAllocator` / `SegmentVec<T>`

- **新建文件**：
  - `crates/rspack_core/src/module_graph/segment_vec.rs`（`SegmentAllocator`、`SegLease`、`SegmentVec<T>`、`SegmentOverlayTable<V>`、`ModuleBitSet`）
  - `crates/rspack_core/src/module_graph/module_index.rs`（`ModuleIdx`、`ModuleIndexTable`、`SharedModuleIndexTable`）
  - 在 `crates/rspack_core/src/module_graph/mod.rs` 导出并 re-export。

#### 1. 紧凑连续 `ModuleIdx(u32)` 与统一页长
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

#### 2. 双层 Bitset `SegmentAllocator` 与 `SegLease`
```rust
/// 全局段租约分配器（所有按 ModuleIdx 索引的表共享同一个 seg_id 与槽位占用状态）
pub struct SegmentAllocator {
  /// 外层全局 Bitset（64 * 8B = 512 B，仅 4-8 条 Cache Line）：
  /// - bit = 1: 该 segment 属于 make 持久化区间，有空位且当前未被任何 Worker 占用（可领走）
  /// - bit = 0: 已满（冻结只读）/ 未分配 / 正被某 Worker 独占写入 / 属于 Seal 临时段
  avail_segs: [AtomicU64; 64],
  /// 内层每段 256-bit 占用位图（4096 * 32B = 128 KB，或按需分配），
  /// 归属在非并发期（cutout/reset/收尾）维护，租约持有期内由 Worker 独占副本。
  seg_occupied: Box<[[u64; 4]; 4096]>,
  /// 尚未分配过的最小 seg_id
  next_seg: AtomicU32,
  /// make 阶段结束后的段高水位；Seal 阶段临时模块（ConcatenatedModule）严格从 >= make_end_seg 分配，
  /// 不得从 make 的 avail_segs 领取，从而使 reset() 只需整段丢弃 >= make_end_seg。
  make_end_seg: u32,
  seal_mode: bool,
}

/// 单个 Worker（或单线程主循环）的独占段租约
#[derive(Debug)]
pub struct SegLease {
  pub seg_id: u32,
  occupied: [u64; 4], // 独占期间纯本地位操作，零原子、零锁
}
```

#### 核心流转（单原语同时实现分片、零搬迁、满段冻结与空洞回收）
1. **领段（`acquire_lease`）**：
   - `make` 期：扫描 `avail_segs[0..64]`，用 `trailing_zeros()` 找到置位 bit，通过 `fetch_and(!(1 << bit), AcqRel)` 原子抢占独占权（同一时刻绝无两个 Worker 写同一段）；若全 0 则 `next_seg.fetch_add(1, AcqRel)` 开启新段。
   - `Seal` 期（`seal_mode == true`）：不读 `avail_segs`，直接从 `next_seg`（`>= make_end_seg`）分配专属 Seal 段。
2. **段内分配（`alloc_slot` — 零原子、零锁）**：
   - 在 `SegLease` 本地用 `(!occupied[w]).trailing_zeros()` 找到空槽 `off`，置位 `occupied`，返回 `ModuleIdx::from_parts(seg_id, off)`；
   - 当 `occupied == [u64::MAX; 4]`（写满 256 槽），回写 `seg_occupied[seg_id]` 并丢弃租约（**不把 bit 置回 `avail_segs`**），下一次分配自动领新段。从此满段彻底冻结为只读。
3. **收尾归还（`release_lease`）**：
   - `make` 结束时，Worker 手里未写满的尾段回写 `seg_occupied[seg_id]` 并把 `avail_segs` 对应 bit 置回 `1`；**下次增量 `rebuild` 优先领回未满段接着填，零累计尾段浪费**。
4. **Watch `cutout` 删模块回收（`free_slot`）**：
   - `cutout`（单线程）清掉 `seg_occupied[seg_id]` 对应 bit：
     - 若整段变为全 0（`[0; 4]`）：清空 `avail_segs` bit（或保留按需分配），**立即 `drop` 释放各表对应的 `Segment<T>` 内存归还 OS**，并将 `spine[seg_id]` 置空（下次领到该 `seg_id` 时按需重分配）；
     - 若从「满」变成「有空位」：置位 `avail_segs` 对应 bit，下一轮 `repair` 自动回填复用的空槽。
5. **Seal 回滚（`reset_seal_segments`）**：
   - 增量 `rebuild` 执行 `reset()` 时，遍历 `seg_id in make_end_seg..next_seg`：整段释放各表对应的 `Segment<T>`、清空 `seg_occupied[seg_id]`、`next_seg.store(make_end_seg)`、`seal_mode = false`。

#### 3. `SegmentVec<T>`（固定外层目录 + 槽级 `UnsafeCell` 并发安全）
```rust
struct Segment<T> {
  /// 必须使用槽级 UnsafeCell<MaybeUninit<T>>，不可对整段取 &mut [T]：
  /// 未满段在被单个 Worker 写入新槽 off 时，其他线程可能正在并发读取同段内已发布的旧槽；
  /// 槽级内部可变性 + 写入后 Release 发布到 id_to_idx，在 Rust/Miri 内存模型下无数据竞争与别名 UB。
  slots: [UnsafeCell<MaybeUninit<T>>; 256],
}

pub struct SegmentVec<T> {
  /// 固定 32 KB 外层目录，自身永不扩容；段按需惰性分配，地址终身不变（永不 realloc）。
  /// Seal 阶段新建 ConcatenatedModule 时，normal_modules 表不会为 Seal 段分配 64 KB 内存。
  spine: Box<[AtomicPtr<Segment<T>>; 4096]>,
}
```
- **安全封装不变量**：
  - `write_slot(&self, idx: ModuleIdx, val: T)`：仅允许持有该 `seg_id` 独占 `SegLease` 的写入方调用（段不存在时由持有者一次性分配并 `Release` 存入 `spine[seg_id]`），写完 `slots[off]` 后再将 `(id -> idx)` 发布到 `id_to_idx`；
  - `get(&self, idx: ModuleIdx) -> Option<&T>`：检查段指针非空（`Acquire`）且槽位已占用，**Wait-Free 无锁直读**，仅 2 条位运算 + 2 次指针解引用；
  - `drop_slot(&mut self, idx: ModuleIdx) -> Option<T>` / `drop_segment(&mut self, seg_id: usize)`：在独占阶段（`cutout` / `reset` / `Drop`）按 `seg_occupied` 位图精确 `assume_init_read` / `drop_in_place`，杜绝内存泄漏或 double-drop；
  - `preallocate_segments(&mut self, count: usize)`：冷启动时根据「线程池大小 + `Meta.last_module_count`」一次性预先分配 `spine[0..count]` 的段内存（仅对稠密表调用，稀疏表如 `other_modules` 与 Seal 段保持惰性分配）。

#### 3.1 按线程池大小 + 缓存 Hint 预分配 Segment
冷启动即使没有持久化缓存（`last_module_count == None`），也应按线程池 / Worker 池大小预分配初始段，避免启动瞬间多个 Worker 争抢 `next_seg` 并在热路径上集中触发大页堆分配：

```rust
/// 计算主 Compilation 启动时的预分配 segment 数量：
/// - 下界为线程池 / Worker 池大小（无缓存冷启动也能保证每 Worker 启动即有专属段）；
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

- **预分配动作拆分为两层**：
  1. **逻辑预留（`SegmentAllocator::preallocate_segments(count)`）**：在初始化阶段将 `next_seg` 推进至 `count`，并把 `avail_segs` 的 `0..count` 位置 `1`（`seg_occupied[0..count]` 全 `0`）。后续并发 `make` 启动时，`W` 个 Worker 可直接 1:1 领取初始 `SegLease`，零启动竞争。
  2. **物理段预分配（仅稠密表）**：对必定高频写入的稠密表调用 `SegmentVec::preallocate_segments(count)`——包括 `idx_to_id`、`SegmentModuleStore::metas`、`SegmentModuleStore::modules`（Phase B 为 `normal_modules`）、`ModuleGraphData::module_graph_modules` 的 `base`；**不对 `other_modules`（< 5%）与 Seal 临时段预分配**。
- **内存开销与小项目边界**：
  - 典型 8–16 核机器无缓存冷启动预分配 8–16 段：`metas`（128–256 KB）+ `normal_modules`（0.5–1 MB）+ `module_graph_modules`（128–256 KB），合计仅 **~0.8–1.5 MB**；
  - 若小项目实际未填满全部预分配段，`make` 结束时 `FrozenAdjacencyCsr::node_count` 按**实际最高非空段 `(highest_non_empty_make_seg + 1) * MODULE_SEG_LEN`**（不超过 `make_end_seg * MODULE_SEG_LEN`）计算，避免小项目为未用的预分配尾段浪费 CSR `offsets`；空闲预分配段保留在 `avail_segs` 中供后续增量 `rebuild` 零分配复用。
  - `ModuleExecutor` 临时子图固定只预分配 `1` 段（或按需惰性分配），不受主线程池大小影响。

#### 4. `SegmentOverlayTable<V>` 与 `ModuleBitSet`
- **`SegmentOverlayTable<V>`**（替代 `OverlayMap<ModuleIdentifier, ModuleGraphModule>`）：
  - `base: SegmentVec<V>`（持久化 `make` 段），`overlay: Option<FxHashMap<ModuleIdx, OverlayValue<V>>>`（或 `DenseIdOverlayMap<ModuleIdx, V>`），`checkpointed: bool`。
  - 特性：
    - Seal 期修改已有模块（`seg_id < make_end_seg`，如 `code_splitter` 写 `depth`/`pre_order_index`、`SideEffectsFlagPlugin` 改边）时按需写进 `overlay`；
    - Seal 期新增 `ConcatenatedModule`（`seg_id >= make_end_seg`）可直接写进 Seal 段（或 `overlay`），`reset()` 一键清空 `overlay` 并整段释放 `>= make_end_seg`。
- **`ModuleBitSet`**：
  - 结构：`words: Vec<u64>`（统一替代所有模块布尔集合）。
  - 因为 `ModuleIdx` 天然是紧凑 `0..max_idx`（无高 8 位稀疏前缀），**无论是跨 rebuild 的 `AsyncModulesArtifact` / `ImportedByDeferModulesArtifact`，还是单次 Seal 的 `visited` / `FrozenAdjacencyCsr::{modified_out, modified_in}`，全部直接共用同一个 `ModuleBitSet`**！

#### 5. `ModuleIndexTable` 与隔离/ABA 不变量
```rust
pub struct ModuleIndexTable {
  pub allocator: SegmentAllocator,
  id_to_idx: IdentifierMap<ModuleIdx>,
  /// 反向查表：ModuleIdx -> ModuleIdentifier，同样存进 SegmentVec 实现 O(1) 无搬迁反查
  idx_to_id: SegmentVec<ModuleIdentifier>,
  /// 单线程阶段持有的默认租约（后续并发 make 改为每个 Tokio Worker 各自持有）
  active_lease: Option<SegLease>,
}

pub type SharedModuleIndexTable = Arc<RwLock<ModuleIndexTable>>;
```

必须守住的 5 个关键不变量：
1. **空洞复用防 ABA（Watch `cutout` 契约）**：
   - `cutout` 删除模块 `idx` 并把槽位释放回 `avail_segs` 之前，**必须同步清空所有按 `ModuleIdx` 索引的伴随表在该 `idx` 上的状态**（`ModuleIndexTable::id_to_idx`、`SegmentModuleStore`、`ModuleGraphModule`、`ExportsInfoArtifact::module_exports_info`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`），确保新模块复用该 `idx` 时读到 100% 干净状态。
2. **Seal 段与 `make` 段严格隔离**：
   - `ModuleConcatenationPlugin`（`crates/rspack_plugin_javascript/src/plugin/module_concatenation_plugin.rs:2121`）新增的临时 `ConcatenatedModule` 仅在 `seal_mode == true` 下从 `seg_id >= make_end_seg` 分配；`reset()` 整段丢弃并同步从 `id_to_idx` 移除对应条目，绝不泄漏到下一轮 `make`。
3. **确定性禁令**：
   - `ModuleIdx` 受段租约顺序与空槽复用影响，**严禁**用于模块 ID 分配、chunk 排序或 Hash 计算（排序仍按 `ModuleIdentifier` / AST 依赖顺序 / `pre_order_index`）。
4. **`SharedModuleIndexTable` 共享与 `ModuleExecutor` 隔离**：
   - 主 `Compilation` 在 `Compilation::new`（`crates/rspack_core/src/compilation/mod.rs`）创建一份 `SharedModuleIndexTable`（按 `default_prealloc_segments(last_module_count_hint, None)` 预分配初始段），注入 `build_module_graph_artifact.module_graph`、`exports_info_artifact`、`async_modules_artifact`、`imported_by_defer_modules_artifact`；`IncrementalArtifacts::recover`（`crates/rspack_core/src/artifacts/incremental_artifacts.rs`）跨 rebuild 保持共享同一句柄。
   - `ModuleExecutor`（`crates/rspack_core/src/compilation/build_module_graph/module_executor/mod.rs:61-75`）在 `ModuleExecutor::default()` 中创建独立的 `SharedModuleIndexTable`（固定仅预分配 `1` 段），与主 `Compiler` 编号空间 100% 隔离。
5. **线程池大小 + 持久化缓存容量提示（绝不持久化 `ModuleIdx`）**：
   - 涉及文件：`crates/rspack_core/src/compiler/mod.rs`（`struct Meta` 第 36 行、`store_cache_metadata` 第 244 行、`build_inner` 第 277 行）。
   - 扩展 `Meta` 增加 `last_module_count: u32`、`last_connection_count: u32`，读取时 clamp（如 `min(1_000_000)` / `min(4_000_000)`），与 Tokio 线程池大小共同通过 `default_prealloc_segments` 决定冷启动初始段数，并预分配 `id_to_idx` 与 `PagedSlots` 容量。

---

### 2.2 `Module` 热冷拆分、提前入图槽位状态机与统一 N-API `ModuleStoreGuard`

对照 `crates/rspack_core/src/normal_module.rs:84-126` 与全仓约 15 个 `impl Module` 类型（`NormalModule` 占 95%+），将 `ModuleGraphData::modules` 改造为可由 `Arc<RwLock<SegmentModuleStore>>` 共享的 **`SegmentModuleStore`**：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleKindTag {
  Normal,
  Other,
}

/// 槽位生命周期状态机（每段额外 [AtomicU8; 256] = 256 B）：
/// 把全部并发独占修改与跨 .await JS 回调的 unsafe 收口到 SegmentModuleStore 单点。
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotState {
  Empty = 0,              // 未初始化
  BuildingRust = 1,       // Factorize 胜出提前入图，仅唯一 Rust BuildingModuleHandle 独占可变
  BuildingJsBorrowed = 2, // Rust 正在 .await JS 回调（buildModule / loader / succeedModule），让出访问权
  BuildingJsActive = 3,   // JS 某次 N-API 调用正在临界区内读写该槽（CAS 短锁，防多 JS 线程重入）
  Published = 4,          // Build 完成（finish），永久只读，全线程 Wait-Free 并发 &T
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

/// 基于统一 ModuleIdx = (seg_id << 8 | off) 坐标的 SoA 模块仓库
pub struct SegmentModuleStore {
  /// 槽位原子状态与版本号（每段 [AtomicU8; 256] + [AtomicU32; 256]，用于提前入图与防 ABA）
  pub states: SegmentVec<AtomicU8>,
  pub generations: SegmentVec<AtomicU32>,
  /// 1. 通用热元数据（每段 16 KB）
  pub metas: SegmentVec<ModuleMeta>,

  // --- Phase A（Step 2 ~ Step 4，零破坏外部插件，先拿 80% 遍历与缓存收益）---
  pub modules: SegmentVec<ModuleRef>,

  // --- Phase B（Step 5，提前入图 + 彻底消除 95%+ NormalModule 的 Arc<dyn Module> 与 N-API 裸指针）---
  // /// 2. NormalModule 冷/专属数据（每段 64 KB；Seal 临时段惰性不分配，零浪费）
  // pub normal_modules: SegmentVec<NormalModuleData>,
  // /// 3. 外部 / 特殊模块（< 5%，仅含 Other 模块的段才惰性分配）
  // pub other_modules: SegmentVec<Arc<dyn Module>>,
}

/// 唯一写句柄（严格禁止 Clone / Copy）：
/// Factorize 胜出后立即入图并持有，BuildTask / RunnerContext 跨 .await 仅传递此 16 B 句柄。
pub struct BuildingModuleHandle {
  store: Arc<RwLock<SegmentModuleStore>>,
  idx: ModuleIdx,
  generation: u32,
  published: bool,
}

/// N-API 侧统一安全访问句柄（取代全仓 10 处 NonNull<dyn Module> 裸指针）：
/// 主 Compilation 与 ModuleExecutor（importModule 子图）各自持有独立 store，N-API 统一只持 Weak。
#[derive(Clone)]
pub struct ModuleStoreGuard {
  /// 必须用 Weak，防止 JS 插件长期缓存 Module 对象钉死整张旧图内存
  pub store: Weak<RwLock<SegmentModuleStore>>,
  pub idx: ModuleIdx,
  pub generation: u32,
}
```

#### Phase A → Phase B 两步演进（控制改动面与风险）
- **Phase A（Step 2 ~ Step 4）**：
  - `SegmentModuleStore` 维护 `metas: SegmentVec<ModuleMeta>` + `modules: SegmentVec<ModuleRef>`。
  - `add_module` 写入时同步填充 `ModuleMeta` 并将状态置为 `Published`；4 个热点 Seal Pass 只读 `identifier` / `module_type` / `build_meta` / `factory_meta` / `layer` / `has_top_level_await` / `side_effect_free` 的路径直读 `module_meta_by_idx(idx)`（零 vtable、连续 16 KB 物理页扫描），对外 `&ModuleRef` API 与全部外部插件 100% 兼容。
- **Phase B（Step 5：Factorize 提前入图 + 去 `NormalModule` 的 `Arc` + 消除 N-API 裸指针）**：
  - **1. Factorize 成功即入图（原地构建）**：
    - 全仓 `impl Module::build` 均只原地修改内部字段（`build_result`、`factory_meta`、`match_resource`、`cached_source_sizes`），不会替换模块类型。
    - `FactorizeTask`（`crates/rspack_core/src/compilation/build_module_graph/graph_updater/repair/factorize.rs:140-160`）在 `module_factory.create()` 成功并抢占 `id` 胜出时，直接用 `SegLease` 占槽写入初始 `ModuleMeta` + `NormalModuleData`（或 `Other`），置 `SlotState::BuildingRust`，返回唯一 `BuildingModuleHandle`；
    - `BuildTask` 与 `NormalModule::build` 的 `RunnerContext`（`normal_module.rs:462-477`）不再 move `Box<NormalModule>`，仅传递 16 B 的 `BuildingModuleHandle` 跨 `.await`；
    - `ModuleIndexTable::id_to_idx` 的抢占直接兼任去重职责，可移除 `ModuleBuildRegistry::claimed_modules`（`factorize.rs:106`）这张独立并发 `IdentifierDashSet`。
  - **2. 跨 `.await` JS 回调的 RAII 借用与发布**：
    - 进入 `buildModule` / JS Loader / Parallel Worker / `succeedModule` 前调用 `let _js = handle.borrow_to_js()`：构造时将 `SlotState` 从 `BuildingRust` → `BuildingJsBorrowed`（此时 Rust 侧不再持有任何 `&mut` 引用），`.await` 返回或 unwind 时 `Drop` 切回 `BuildingRust`；
    - N-API 侧通过 `ModuleStoreGuard` 访问时，若读到 `Published` 则无锁只读；若读到 `BuildingJsBorrowed` 则 `CAS(BuildingJsBorrowed -> BuildingJsActive)` 进入短暂临界区读/写并在退出时恢复 `BuildingJsBorrowed`；若 JS 插件缓存对象并在回调外非法修改，状态已是 `BuildingRust`/`Published`，立即报错拦截，杜绝数据竞争与 UB；
    - `succeedModule` 完成后调用 `handle.publish()`（消费唯一写句柄）：同步刷新 `ModuleMeta` 热字段，将 `SlotState` 原子置为 `Published (Release)`。
  - **3. 提前入图的 3 个硬性不变量**：
    1. **对外可见门槛仍为 `Published`**：常规只读接口 `module_by_idx` / `module_by_identifier` **仅对 `SlotState::Published` 返回 `Some`**，既满足 Rust 并发别名规则（`BuildingRust` 期间绝不对外暴露 `&T`），又 100% 兼容既有依赖 `module_by_identifier().is_some()` 判断「模块已 build 完成」的逻辑（如 `repair/add.rs:76-79`、`graph_updater/mod.rs:38,51`）；
    2. **失败/取消清理（Abort-on-Drop）**：若 `BuildingModuleHandle` 未调用 `publish()` 就被 `Drop`（如 `options.bail` 或早停取消），`Drop` 内须清理该槽位、从 `id_to_idx` 移除并归还 `occupied` bit，防止残留半成品脏槽；
    3. **与 `cutout`/`reset` 并发安全**：N-API 侧通过 `Weak::upgrade()` + `RwLock::read()`（无竞争 ~5 ns，Seal 全程只读无写锁竞争）+ `generation` 校验防 ABA，防止与 Watch `cutout` / Seal `reset` 的整段释放冲突。
  - **4. 彻底消灭 N-API 10 处 `NonNull<dyn Module>` 裸指针**：
    - 统一替换 `crates/rspack_binding_api/src/module.rs:277` 的 `ModulePointer` 及全部 10 处调用（`interceptor.rs:1301,1322,1341`、`js_loader/context.rs:565,567`、`raw_module/mod.rs:927`、`raw_lazy_compilation.rs:55`、`raw_circular_dependency.rs:156`、`raw_ids.rs:66`）为 `ModuleStoreGuard`；
    - 同步将 `ModuleGraph` 查询返回类型升级为轻量值类型 `ModuleView<'a>`（`Normal(&'a ModuleMeta, &'a NormalModuleData)` / `Other(&'a ModuleMeta, &'a dyn Module)`），适配 `rspack_binding_api` 与 `rspack_stats`。

---

### 2.3 扁平化 `ModuleGraphData`、`ModuleGraphModule`、`ModuleGraphConnection` 与双向 CSR

涉及文件：
- `crates/rspack_core/src/module_graph/mod.rs`
- `crates/rspack_core/src/module_graph/module.rs`
- `crates/rspack_core/src/module_graph/connection.rs`
- `crates/rspack_core/src/module_graph/internal.rs`

#### 结构体改造清单

| 组件 / 字段 | 现状 | 改造后 | 说明 |
| --- | --- | --- | --- |
| `ModuleGraphData::module_index_table` | 无 | `SharedModuleIndexTable` | 统一持有 `SegmentAllocator` 与 `id <-> idx` 双向映射 |
| `ModuleGraphData::modules` | `RollbackMap<ModuleIdentifier, ModuleRef, ...>` | `SegmentModuleStore` | 双层 Bitset `SegmentVec`；满段只读冻结；Seal 段 `reset()` 整段释放；热点字段零 vtable |
| `ModuleGraphData::module_graph_modules` | `OverlayMap<ModuleIdentifier, ModuleGraphModule, ...>` | `SegmentOverlayTable<ModuleGraphModule>` | 共享同一 `ModuleIdx` 坐标，消除双层哈希查表 |
| `ModuleGraphConnection` | 仅存 `module_identifier` / `original_module_identifier` | 增加 `module_idx: ModuleIdx`、`original_module_idx: Option<ModuleIdx>` | 图遍历直接拿 `ModuleIdx` 跳转，彻底跳过 `id_to_idx` |
| `ModuleGraphModule` 邻接表 | `FxHashSet<ModuleGraphConnectionId>` × 2 | `CompactConnectionSet`（`<= 32` 内联 `SmallVec<[ModuleGraphConnectionId; 4]>`，`> 32` 升级 `FxHashSet` 防超高入度模块 `cutout` 退化）+ 冻结态 `FrozenAdjacencyCsr` | 消除 95%+ 模块的 `2 * N` 碎堆哈希表 |
| `ModuleGraphData::frozen_adjacency` | 无 | `Option<FrozenAdjacencyCsr>` | 在 `finish_module_graph_pass` 后**无条件**构建，`reset()` 时清空 |
| `dependencies` / `connections` / `dependency_id_to_*` | 已有 `PagedSlots` / `DenseIdOverlayMap` | 保留不变，补 `with_flat_capacity` 预分配 | 与 `SegmentVec` 预分配风格统一 |

#### 冻结态双向 CSR 结构（直接用 `ModuleIdx` 索引，零换算）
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

#### CSR 冻结时机与全量图修改入口（避坑清单）
1. **无条件冻结**：
   - 现有 `module_graph.checkpoint()` 在 `crates/rspack_core/src/compilation/build_module_graph/pass.rs:96-104` 仅在开启 `IncrementalPasses::BUILD_MODULE_GRAPH` 时调用。
   - **`module_graph.freeze_adjacency()` 必须在 `run_build_module_graph_phase` 的 `finish_module_graph_pass(compilation).await?` 之后无条件调用**（同时将 `allocator` 切换为 `seal_mode = true` 并记录 `make_end_seg`），确保生产模式冷构建同样走 CSR！
   - 构建 CSR 时，每个节点的出边/入边切片按 `ModuleGraphConnectionId` 排序，保证下游 100% 确定性。
   - `ModuleGraph::reset()` 清空 `frozen_adjacency = None`、调用 `reset_seal_segments()` 整段丢弃 `>= make_end_seg` 的临时模块，并 reset 各 overlay。
2. **必须同步 `ModuleIdx` 与 CSR 脏标记的全部图修改入口**：
   - `add_module_graph_module`（`module_graph/mod.rs:468`）：`make` 期通过租约分配；`seal_mode == true` 时从 Seal 段分配。
   - `add_module`（`module_graph/mod.rs:602`）：查 `get_idx`（若尚无则分配），同步写入 `ModuleMeta` 与 `ModuleRef`（Phase B 拆入 `normal_modules` / `other_modules`）。
   - `set_resolved_module`（`module_graph/mod.rs:768`）：填充 `ModuleGraphConnection::{module_idx, original_module_idx}`；冻结态下标脏。
   - `do_update_module`（`module_graph/mod.rs:1128`，`SideEffectsFlagPlugin`）：更新 `connection.module_idx`，对旧/新目标节点标 `modified_in`。
   - `move_module_connections`（`module_graph/mod.rs:512`）：更新 `original_module_idx` / `module_idx`，对 `old_module`、`new_module` 标 `modified_out` / `modified_in`。
   - `batch_copy_connections`（`module_graph/mod.rs:923`，`ModuleConcatenationPlugin`）：更新 `original_module_idx`，对源标 `modified_out`、对目标标 `modified_in`。
   - `batch_set_connections_original_module`（`module_graph/mod.rs:1206`）：同步更新 `original_module_idx`。
   - `batch_set_connections_module`（`module_graph/mod.rs:1218`）：同步更新 `module_idx`。
   - `batch_add_connections`（`module_graph/mod.rs:1230`）与 `batch_remove_connections`（`module_graph/mod.rs:1254`）：按非空 `outgoings`/`incomings` 标脏。
   - `revoke_dependency` / `revoke_module`（`module_graph/mod.rs:369, 430`）：在 `cutout` 阶段清空被删模块在 `SegmentModuleStore`、`module_graph_modules` 与伴随 Artifact 中的槽位，再归还 `occupied` bit（全空段同步释放）。
3. **对外兼容与内部高速接口**：
   - 保留全部 `&ModuleIdentifier` 公开方法（内部查一次 `module_idx(id)` 转发）；
   - 新增内部高速接口：`module_idx`、`module_id_by_idx`、`module_meta_by_idx`、`module_by_idx`、`module_graph_module_by_idx`、`outgoing_connection_ids_by_idx`（未标脏且 `idx < node_count` 直返 `&[ModuleGraphConnectionId]` CSR 切片）、`incoming_connection_ids_by_idx`、`get_outgoing_connections_by_idx`、`get_incoming_connections_by_idx`。
4. **内存统计更新**：
   - 扩展 `ModuleGraph::dense_storage_stats()`（`crates/rspack_core/src/module_graph/mod.rs:216`）与 `xtask/benchmark/examples/module_graph_rebuild_memory.rs`，统计 `modules`（含 `metas` / `normal_modules` / `other_modules` 活跃段数与字节数）、`module_graph_modules`、`frozen_adjacency`。

---

### 2.4 扁平化高频伴随 Artifact 与 `PagedSlots` 补齐

#### 1. `PagedSlots` / `DenseIdOverlayMap` 补齐
- `crates/rspack_core/src/module_graph/rollback/paged_slots.rs`：新增 `with_flat_capacity(cap: usize)`（仅 `Vec::with_capacity`，保持 `len == 0` 防误触发 `demote_flat`）、`live_len()`、`iter_mut()`、`par_iter()`、`par_iter_mut()`。
- `crates/rspack_core/src/module_graph/rollback/dense_id_overlay_map.rs`：新增 `with_flat_capacity(cap: usize)`、`len()`、`iter()`、`has_checkpoint()`、`par_iter_mut()`（若已 `checkpoint()`，先将未物化的 `base` 存活项物化进 `overlay` 后并行可变迭代，满足 `ExportsInfoArtifact::reset_all_exports_info_used()`）。

#### 2. `ExportsInfoArtifact`（`crates/rspack_core/src/artifacts/exports_info_artifact.rs`）
- **前置修复：`ExportsInfo(u32)` 改为 per-Artifact 0-based 分配**：
  - 现状：`crates/rspack_core/src/exports/exports_info.rs:11-16` 使用全局静态 `NEXT_EXPORTS_INFO_UKEY: AtomicU32`。
  - 改造：
    1. 为 `ExportsInfo(u32)` 实现 `From<u32>` 与 `Deref<Target = u32>`；
    2. 在 `ExportsInfoArtifact` 新增 `pub fn alloc_exports_info(&mut self) -> ExportsInfoData`（按 `DenseIdOverlayMap::next_index()` 从 0 分配）；
    3. 全仓仅 2 处调用 `ExportsInfoData::default()`：`crates/rspack_core/src/artifacts/exports_info_artifact.rs:34` 与 `crates/rspack_plugin_javascript/src/plugin/flag_dependency_exports_plugin.rs:704`（该处已持有 `&mut ExportsInfoArtifact`）；
    4. `checkpoint()`（`crates/rspack_core/src/compilation/finish_modules/mod.rs:30`）后新分配的 `ExportsInfo` 落入 overlay，`reset()` 时 `next_index()` 自动回退到 base 边界。
- **存储扁平化**：
  - `module_index_table: SharedModuleIndexTable`
  - `module_exports_info: SegmentVec<ExportsInfo>`（或 `DenseIdOverlayMap<ModuleIdx, ExportsInfo>`，与 `ModuleIdx` 同坐标，Watch `cutout` 时同步清除被删 `idx`，`reset()` 时整段丢弃 `>= make_end_seg`）
  - `exports_info_map: DenseIdOverlayMap<ExportsInfo, ExportsInfoData>`（替代 `RollbackAtomMap`，dev 模式消除 `checkpoint()` 整表 `HashMap::clone()`；prod 模式 `reset_all_exports_info_used()` 走 `par_iter_mut()`）。
- **新增高速接口**：`get_exports_info_by_idx`、`get_exports_info_optional_by_idx`、`get_exports_info_data_by_idx`、`get_exports_info_data_mut_by_idx`、`set_exports_info_by_idx`。

#### 3. `AsyncModulesArtifact` 与 `ImportedByDeferModulesArtifact`
- 涉及文件：`crates/rspack_core/src/artifacts/async_modules_artifact.rs`、`crates/rspack_core/src/artifacts/imported_by_defer_modules_artifact.rs`。
- 改造：内部由 `IdentifierSet` 改为 `{ bits: ModuleBitSet, module_index_table: SharedModuleIndexTable }`；Watch `cutout` 同步清零被删 `idx` 的 bit，Seal `reset()` 同步截断 `>= make_end_seg * 256`；暴露零开销 `*_idx` 方法与兼容的 `&ModuleIdentifier` 方法。

---

### 2.5 4 个热点 Seal Pass 切入 `ModuleIdx` + `ModuleMeta` + CSR

1. **`FlagDependencyExportsPlugin`**（`crates/rspack_plugin_javascript/src/plugin/flag_dependency_exports_plugin.rs`）：
   - `visited` / 队列改用 `ModuleBitSet` + `VecDeque<ModuleIdx>`；
   - 出边遍历直调 `get_outgoing_connections_by_idx`，通过 `conn.module_idx` 跳转；
   - 模块属性读 `module_meta_by_idx`（零 vtable），`ExportsInfo` 走 `*_by_idx`，第 704 行改用 `alloc_exports_info()`。
2. **`FlagDependencyUsagePlugin`**（`crates/rspack_plugin_javascript/src/plugin/flag_dependency_usage_plugin.rs`）：
   - BFS 队列与去重表改用 `ModuleIdx` + `ModuleBitSet` / 按 `idx.0` 索引的 `Vec`；
   - 出边、`ModuleMeta`、`ExportsInfo` 读写全走 `*_by_idx`。
3. **`BuildChunkGraph` / `CodeSplitter`**（`crates/rspack_core/src/compilation/build_chunk_graph/code_splitter.rs`、`crates/rspack_core/src/compilation/build_chunk_graph/mod.rs`）：
   - `assign_depths` 与模块顺序遍历（`pre_order_index` / `post_order_index` / `depth`）的内层 `visited` 与出边遍历改用 `ModuleIdx` + `ModuleBitSet` + CSR 切片。
4. **`ModuleConcatenationPlugin`**（`crates/rspack_plugin_javascript/src/plugin/module_concatenation_plugin.rs`）：
   - 入边/出边遍历改走 `get_incoming_connections_by_idx` / `get_outgoing_connections_by_idx`；
   - 候选检查、bailout、`ModuleMeta`（`build_meta` / `module_type` / `kind`）、`AsyncModules` / `ExportsInfo` 查询全走 `*_by_idx`。

---

### 2.6 `BuildInfo` 折叠瘦身（`JsHotBuildInfo` Inline + `Snapshot` Box + 惰性 `assets`）

涉及文件：`crates/rspack_core/src/module.rs`（`struct BuildInfo` 第 473 行）、`crates/rspack_core/src/cache/snapshot/mod.rs`、`crates/rspack_core/src/compilation/build_module_graph/module_executor/mod.rs:195`、`crates/rspack_binding_api/src/build_info.rs`。

#### 现状诊断
当前空壳 `BuildInfo::default()` 在 64 位平台内联体积约 **~950–1,050 B**（横跨 ~15 条 Cache Line），且 `assets: BindingCell<FreezeLock<CompilationAssets>>` 默认急分配 **3 次堆对象**（`Arc<Heap>` + `Box<FreezeLock>` + `Box<HashMap>`），2 万模块仅空壳 + 默认堆对象就占 **~25 MB+**：
1. `snapshot: OnceCell<Snapshot>` 未加 `Box`，`Snapshot` 含 12 个 `Option<HashMap/HashSet/Vec>`，内联白占 **~350–400 B**；
2. `dependencies: LoaderDependencies` 内联 4 个 `InternedPathSet`（**128 B**），95% 模块只有 1 个 `file`，`context`/`missing`/`build` 全空；
3. `json_data`（未 Box，~32–40 B）、`asset`、`css` 与 JS AST 分析字段严格互斥，却同时占据所有模块的内联槽位；
4. 6 个 `bool` + 5 个小 enum/三态 `Option<bool>` 零散排布（实际信息量仅 14 bits）。

#### 折叠设计（为什么 `JsHotBuildInfo` 必须 Inline 而非 Box）
真实 Rspack 项目中 **90%+ 模块是 TypeScript / JavaScript**。若把 `JsHotBuildInfo`（104 B）单独 `Box`，会给 90%+ 模块多出 ~1.85 万次堆分配 + 二次指针跳转 + 分配器 size-class（104 B → 128 B）浪费，总内存反而高于直接 inline；将 `JsHotBuildInfo` 直接 inline 进 `BuildInfoPayload` 后，比它小的 `AssetBuildInfo`（~32 B）和 `JsonValue`（~32–40 B）也能搭便车直接 inline（0 额外堆分配），仅比它胖的 `CssBuildInfo`（~180 B）保留 `Box`：

```rust
/// 11 个 bool / 小 enum / 三态 Option<bool> + External/RscEntry 空声明标记，全压进 4 B
#[cacheable]
#[derive(Debug, Clone, Copy)]
pub struct BuildInfoFlags(pub u32);
// bit 0: cacheable, bit 1: strict, bit 2: has_direct_eval, bit 3: need_create_require,
// bit 4: module, bit 5: inline_exports, bit 6: module_argument, bit 7: exports_argument,
// bits 8..9: module_exports_accessed (None / Some(false) / Some(true)),
// bits 10..11: type_reexports_presence, bits 12..13: import_phase,
// bit 14: empty_top_level_declarations（ExternalModule / RscEntryModule 设 Some(empty) 时零分配）

/// 90%+ TS/JS 模块的高频热字段：直接 inline，0 额外堆分配，0 二次指针跳转
#[cacheable]
#[derive(Debug, Default)]
pub struct JsHotBuildInfo {
  #[cacheable(with=AsVec<AsPreset>)]
  pub esm_named_exports: HashSet<Atom>,        // 32 B（~85%+ TS/ESM 文件非空）
  #[cacheable(with=AsOption<AsVec<AsPreset>>)]
  pub top_level_declarations: Option<AtomSet>, // 32 B（~95%+ TS 文件非空，NonNull niche）
  #[cacheable(with=AsOption<AsVec<AsPreset>>)]
  pub side_effects_free: Option<AtomSet>,      // 32 B（prod 占比高；dev 若 bench 显示偏空可下沉到 cold）
  pub cold: Option<Box<JsColdBuildInfo>>,      // 8 B（90%+ 普通 TS 文件为 None）
} // 共 104 B

/// 仅 barrel / eval / HMR / RSC / Rslib dts 等少数模块才分配
#[cacheable]
#[derive(Debug, Default)]
pub struct JsColdBuildInfo {
  #[cacheable(with=AsVec<AsPreset>)]
  pub mutated_bindings: HashSet<Atom>,
  pub all_star_exports: Vec<DependencyId>,
  #[cacheable(with=AsVec)]
  pub deferred_pure_checks: HashSet<DeferredPureCheck>,
  pub module_concatenation_bailout: Option<Cow<'static, str>>, // 消除 "eval()" / "HMR" 等静态字面量堆分配
  #[cacheable(with=AsOption<AsInner>)]
  pub collected_typescript_info: Option<Box<CollectedTypeScriptInfo>>,
  pub rsc: Option<Box<RscMeta>>,
  pub isolated_dts: Option<Box<IsolatedDts>>,
}

#[cacheable]
#[derive(Debug, Default)]
pub enum BuildInfoPayload {
  #[default]
  None,                   // External / Raw / Context / Wasm（0 堆分配）
  Js(JsHotBuildInfo),     // 直接 inline（0 额外堆分配）
  Asset(AssetBuildInfo),  // 搭便车直接 inline（~32 B < 104 B，0 额外堆分配）
  Json(JsonValue),        // 搭便车直接 inline（~32-40 B < 104 B，0 额外堆分配）
  Css(Box<CssBuildInfo>), // 仅 ~180 B 的 CSS 走 Box，不撑大 TS 模块
} // 约 112 B

/// 仅 DefinePlugin/ProvidePlugin、bailout、自定义 JS loader extras 时按需分配
#[cacheable]
#[derive(Debug, Default)]
pub struct BuildInfoRare {
  pub value_dependencies: HashMap<Box<str>, Box<str>>,
  pub optimization_bailouts: Vec<OptimizationBailoutItem>,
  pub extras: crate::Extras,
  #[cacheable(with=Skip)]
  pub extras_version: u64,
}

/// 惰性 assets 封装：必须支持 &self 写入，以兼容 ModuleExecutor::after_build_module_graph
/// （module_executor/mod.rs:195）在 build 完成后通过 &Module 调用 extend_build_assets()。
/// Default 0 次堆分配；extend_build_assets 仅在传入非空时 get_or_init；freeze_build_assets 未初始化直接 no-op。
pub struct LazyBuildAssets(OnceLock<BindingCell<FreezeLock<CompilationAssets>>>);

#[cacheable]
#[derive(Debug)]
pub struct BuildInfo {
  pub flags: BuildInfoFlags,                         // 4 B
  pub hash: Option<RspackHashDigest>,                // 24 B
  pub snapshot: OnceLock<Box<Snapshot>>,             // 16 B（或 OnceBox 8 B；原 ~350-400 B）
  pub assets: LazyBuildAssets,                       // 16 B（或 OnceBox 8 B；原默认 3 次堆分配 -> 0 次）
  pub dependencies: Option<Box<LoaderDependencies>>, // 8 B（原 128 B）
  pub rare: Option<Box<BuildInfoRare>>,              // 8 B（原 ~104 B）
  pub payload: BuildInfoPayload,                     // 112 B（TS/JS/Asset/JSON 全 inline）
} // 总计 ~188-192 B（用 OnceBox 可压到 ~176 B），降幅 > 80%，空壳堆分配 3 -> 0
```

> 预期收益：2 万模块（92.5% TS）的 `BuildInfo` 基础开销从 **~25 MB+（含 6 万次 `assets` 废分配）** 降至 **~3.7 MB（0 次废分配）**，且同步显著压缩 `rkyv` 持久化缓存落盘体积与反序列化耗时。

---

## 三、分步实施顺序与阶段门禁

建议按以下 6 步分批提交（Step 0 独立无耦合，可最先落地拿收益），每步保持全量可编译、可验证：

### Step 0（独立先行）：`BuildInfo` 折叠瘦身（`JsHotBuildInfo` Inline）
1. 按第 2.6 节改造 `crates/rspack_core/src/module.rs` 中的 `BuildInfo`：`BuildInfoFlags(u32)`、`OnceLock<Box<Snapshot>>`、`LazyBuildAssets`、`Option<Box<LoaderDependencies>>`、`Option<Box<BuildInfoRare>>`、`BuildInfoPayload`（`Js(JsHotBuildInfo)` / `Asset` / `Json` inline + `Css(Box)`）。
2. 为 `BuildInfo` 提供平滑访问器方法，同步更新 `crates/rspack_plugin_javascript`、`crates/rspack_plugin_css`、`crates/rspack_plugin_asset`、`crates/rspack_plugin_json`、`crates/rspack_binding_api/src/build_info.rs` 及 `rkyv` 持久化缓存适配。
- **验证**：`cargo check --workspace && pnpm run test:rs && pnpm run build:binding:dev && pnpm --dir tests/rspack-test run test:base && pnpm --dir tests/rspack-test run test -t "cacheCases"`。

### Step 1：双层 Bitset `SegmentVec` 基础设施、线程池预分配与缓存容量提示
1. 新增 `crates/rspack_core/src/module_graph/segment_vec.rs`（`SegmentAllocator`、`SegLease`、`SegmentVec<T>`、`SegmentOverlayTable<V>`、`ModuleBitSet`、`default_prealloc_segments`）。
2. 新增 `crates/rspack_core/src/module_graph/module_index.rs`（`ModuleIdx`、`ModuleIndexTable`、`SharedModuleIndexTable`）。
3. 扩展 `PagedSlots` 与 `DenseIdOverlayMap` 缺失方法（`with_flat_capacity`、`live_len`、`iter`、`par_iter_mut` 等）。
4. 接入主 `Compilation` 与 `ModuleExecutor` 各自的独立 `SharedModuleIndexTable`（主编译按 `default_prealloc_segments` 预分配稠密表初始段，`ModuleExecutor` 仅预分配 `1` 段；确保 `IncrementalArtifacts::recover` 跨 rebuild 一致）。
5. 扩展 `crates/rspack_core/src/compiler/mod.rs` 的 `Meta`，记录并读取（clamp）`last_module_count`、`last_connection_count`，与 Tokio 线程池大小联动决定冷启动预分配段数。
- **验证**：`cargo check --workspace && pnpm run test:rs`。

### Step 2：`SegmentVec` 节点表 + 热 `ModuleMeta`（Phase A）
1. 实现 `SegmentModuleStore`（Phase A：`metas: SegmentVec<ModuleMeta>` + `modules: SegmentVec<ModuleRef>`）。
2. 将 `ModuleGraphData::{modules, module_graph_modules}` 迁移到 `SegmentModuleStore` / `SegmentOverlayTable<ModuleGraphModule>`。
3. 为 `ModuleGraphConnection` 增加 `module_idx`、`original_module_idx`，同步更新第 2.3 节列出的全部图写入/重定向/撤销方法（含 `cutout` 槽位回收与空段释放、Seal `reset()` 整段释放 `>= make_end_seg`）。
4. 保留 `&ModuleIdentifier` 外部兼容接口并暴露 `*_by_idx` / `module_meta_by_idx`。
5. 扩展 `ModuleGraph::dense_storage_stats()` 与 `xtask/benchmark/examples/module_graph_rebuild_memory.rs`。
- **验证**：
  ```bash
  pnpm run test:rs
  pnpm run build:binding:dev
  pnpm --dir tests/rspack-test run test:base
  ```

### Step 3：双向 CSR 邻接表与伴随 Artifact 扁平化
1. 将 `ModuleGraphModule` 邻接表替换为 `CompactConnectionSet`（`SmallVec` + 超大度数升级 `FxHashSet`）。
2. 实现 `FrozenAdjacencyCsr`（直接按 `ModuleIdx(0..node_count)` 索引），在 `crates/rspack_core/src/compilation/build_module_graph/pass.rs` 的 `finish_module_graph_pass` 后**无条件**调用 `module_graph.freeze_adjacency()`（同步切 `seal_mode = true` 并冻结 `make_end_seg`）；在所有 Seal 图修改入口正确置位 `modified_out` / `modified_in`。
3. 将 `ExportsInfo` 改为 per-Artifact 0-based 分配并实现 `Deref<Target = u32>`，扁平化 `ExportsInfoArtifact`（`module_exports_info` + `DenseIdOverlayMap<ExportsInfo, ExportsInfoData>`），确保 `cutout` 同步清理被删 `idx` 防止复用 ABA。
4. 扁平化 `AsyncModulesArtifact` 与 `ImportedByDeferModulesArtifact` 为 `ModuleBitSet`（同样在 `cutout` 清零被删 `idx`）。
- **验证**：
  ```bash
  pnpm run test:rs
  pnpm run build:binding:dev
  pnpm --dir tests/rspack-test run test:base
  pnpm run test:hot
  pnpm --dir tests/rspack-test run test -t "cacheCases"
  ```

### Step 4：4 个热点 Pass 切入 `ModuleIdx` + `ModuleMeta` + CSR（Phase A 验收与 Bench 门禁）
1. 按第 2.5 节依次改造 `FlagDependencyExportsPlugin`、`FlagDependencyUsagePlugin`、`BuildChunkGraph / CodeSplitter`、`ModuleConcatenationPlugin`。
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

### Step 5（Phase B）：Factorize 提前入图 + `NormalModule` 脱离 `Arc<dyn Module>` + N-API 去裸指针
1. 将 `NormalModule` 拆分为 `ModuleMeta` + `NormalModuleData`，`SegmentModuleStore` 升级为 `Arc<RwLock<SegmentModuleStore>>` 并补齐每段 `SlotState`（`[AtomicU8; 256]`）与 `generations`（`[AtomicU32; 256]`），底层存储切换为 `metas: SegmentVec<ModuleMeta>` + `normal_modules: SegmentVec<NormalModuleData>` + `other_modules: SegmentVec<Arc<dyn Module>>`。
2. 落地 `BuildingModuleHandle` 与提前入图：`FactorizeTask` 抢占胜出后即占槽入图（可同步删除 `ModuleBuildRegistry::claimed_modules`），`BuildTask` 与 `RunnerContext` 仅传递 16 B `BuildingModuleHandle` 跨 `.await`，进入 JS 回调前用 `borrow_to_js()` RAII 切换状态，`succeedModule` 后 `publish()` 冻结发布，常规 `module_by_idx` / `module_by_identifier` 仅对 `Published` 可见。
3. 统一 N-API 绑定为 `ModuleStoreGuard`（`Weak<RwLock<SegmentModuleStore>> + ModuleIdx + generation`），彻底删除 `crates/rspack_binding_api/src/module.rs` 中的 `ModulePointer` 及全仓 10 处 `NonNull<dyn Module>` 裸指针；新增轻量值类型 `ModuleView<'a>` 适配 `ModuleGraph` 调用方与 `rspack_stats`。
4. 重复 Step 4 全量测试与第四节 Benchmark（Gate 2），量化去除 95%+ `Arc<dyn Module>` 堆分配与虚调用后的额外 RSS 与 CPU 净收益。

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
覆盖高模块密度（放大图存储、vtable 与遍历开销）、真实复杂应用（Tree-shaking / Scope Hoisting / CSS）及增量 HMR（验证 `SegmentAllocator` 尾段续写、空洞复用、Seal 段整段释放与 `DenseIdOverlayMap::reset()`）：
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
   并配合 `.agents/skills/rspack-allocative/SKILL.md` 采集 Base / Phase A / Phase B 的 allocative 快照，重点对比 `ModuleGraph`（`SegmentModuleStore`、`ModuleGraphModule`、`FrozenAdjacencyCsr`）、`ExportsInfoArtifact`、`AsyncModulesArtifact` 的字节数降幅与多次 rebuild 后的常驻内存曲线（验证空段回收与尾段续写无内存增长）。

### 4.3 核心验收口径
- **端到端耗时**：`10000_production-mode`、`arco-pro_production-mode`、`rome_production-mode` 总耗时下降；
- **单 Pass 耗时**：`module_graph_api`、`flag_dependency_exports`、`flag_dependency_usage`、`build_chunk_graph`、`create_concatenate_module` 明显提速；
- **增量 HMR**：`10000_development-mode_hmr` 无退化（`ExportsInfoArtifact` 去除 dev 模式 `checkpoint()` 整表 clone 与 Seal 段整段释放应有正向收益）；
- **内存占用**：`10000_*` 峰值 RSS、`module_graph_rebuild_memory` 表字节数与 `allocative` 图结构内存显著下降（Step 0 压缩 `BuildInfo` 空壳与 6 万次 `assets` 默认堆分配 + `rkyv` 缓存体积；Phase B 进一步消除 `NormalModule` 的 `Arc` 堆碎片），且 `ROTATE=1` 多轮 rebuild 内存平稳、ID 空间有界；
- **安全与确定性**：Phase B 后 `rspack_binding_api` 模块绑定彻底零 `NonNull<dyn Module>` 裸指针，全部 `unsafe` 收口在 `SegmentModuleStore` 内部；全量 Rust / JS 测试通过，同配置重复冷构建产物字节级一致。

---

## 五、后续演进衔接（固定 Tokio Async Worker 池并发 `make`）

完成本方案后，下一阶段可直接无缝切换 `make` 并发写入，核心数据结构零返工：
1. **固定逻辑 Worker 池 + 双层限流**（不绑 Tokio OS 线程，规避 TSFN `.await` 跨线程迁移）：
   - `repair` 启动固定 `W = clamp(num_cpus * 2..4, 8, 64)` 个 Tokio Async Worker Task，从无锁任务队列（`crossbeam_deque::Injector` + `tokio::sync::Notify`）拉取任务；
   - `tokio::sync::Semaphore(num_cpus)` 仅包住纯 CPU 重算段（SWC parse/transform），`.await` TSFN 前释放，实现 JS 线程与 Rust 多核满载重叠；可选增加 TSFN 背压 `Semaphore` 控峰值 RSS；
   - `active_jobs: AtomicUsize` 归零 + `OnceLock<Error>` 控制优雅收尾与错误早停。
2. **每 Worker 独占 `SegLease` + `LocalShard`**：
   - `repair` 启动前调用 `default_prealloc_segments(hint, Some(W))` 确保至少预分配 `W` 个 segment，启动时每个 Worker 直接 1:1 拿到初始 `SegLease`（启动零 `next_seg` 竞争、零冷段分配停顿）；
   - 后续每写满 256 槽才通过 `SegmentAllocator::acquire_lease()` 领下一段，256 次模块写入仅摊销 1 次 `avail_segs` CAS，彼此天然隔开 16–64 KB 物理页（零伪共享、零 realloc）；
   - 高频细粒度产出（`StagedEdge`、`FactorizeInfo`、`built_module_ids`）写入 Worker 独占的 `LocalShard`（纯 `Vec::push`）；
   - 仅 `ModuleIndexTable::id_to_idx` 升级为并发无锁哈希表（如 `papaya::HashMap`），`insert_if_vacant(id, idx)` 一步完成去重抢占 + 分配 `ModuleIdx` + 提前入图（无需独立 `ModuleBuildRegistry::claimed_modules`），槽位经 `BuildingRust` -> `Published (Release)` 后供全线程无锁并发读。
3. **零拷贝收尾**：
   - `repair` 结束归还所有未满 `SegLease` 至 `avail_segs`（下次 rebuild 续写），直接由 `LocalShard` 并行压平构建本文设计的 `FrozenAdjacencyCsr` 与 4 路并行归并 `FileCounter`。
