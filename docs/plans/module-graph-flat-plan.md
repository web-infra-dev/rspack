# Rspack ModuleGraph 扁平化与双层 Bitset SegmentVec SoA 改造 PoC 执行方案

> 本文档为独立可执行方案，包含背景、精确的源码落点、双层 Bitset `SegmentVec` + `ModuleMeta`/`NormalModuleData` SoA 架构设计与不变量、分步实施清单、验证命令，以及基于 `rspack-ecosystem-benchmark` 与仓内微基准的对比评测流程。

---

## 一、目标、范围与约束

### 1.1 背景与目标
当前 Rspack 的 `ModuleGraph` 中，`DependencyId` 与 `ModuleGraphConnectionId` 已完成向稠密 `u32` 下标 + `PagedSlots` / `DenseIdOverlayMap` 的扁平化迁移，但仍存在四处核心结构性开销：
1. `ModuleIdentifier`（`Ustr`）仍是 `ModuleGraphData::{modules, module_graph_modules}` 及高频伴随表（`ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`、遍历 `visited` 集合等）中的哈希表键；
2. `ModuleGraphModule` 为每个模块单独堆分配两个 `FxHashSet<ModuleGraphConnectionId>`（`outgoing_connections` / `incoming_connections`），造成大量碎堆分配与遍历指针跳转；
3. 占比 95%+ 的 `NormalModule` 均以独立的 `Arc<dyn Module>` 堆对象存储，Seal 期每次读取 `build_meta`、`module_type`、`layer`、`factory_meta` 都要经历 `Arc` 指针追逐 + vtable 虚调用，且热字段与 `loaders` / `request` / `parser_and_generator` 等冷字段混排；
4. N-API 模块绑定（`crates/rspack_binding_api/src/module.rs:277`）仍依赖 10 处 `NonNull<dyn Module>` 裸指针桥接构建期与子图访问，并与 `Arc<dyn Module>` 强耦合。

**本阶段目标**（**零新增第三方 crate 依赖**，`parking_lot` 与 `smallvec` 已在 `crates/rspack_core/Cargo.toml` 中）：
1. **双层 Bitset `SegmentVec<T>`（单原语同时解决并发分片、零重分配、紧凑 `0..N` ID、段级冻结与空页回收）**：
   - 统一 `SEG_LEN = 256`（`idx = (seg_id << 8) | off`），跨表对齐 OS 物理页（x86 4 KB / Apple Silicon 16 KB）；
   - 段级两态模型：**`WorkerOwned`（独占 `Box<Segment<T>>`，仅领全空段，Rust 侧纯 `&mut` 安全写入、零 `UnsafeCell`）→ `Frozen`（写满 256 槽或 `make` 结束交还 `SegmentModuleStore`，此后直到下一次 `rebuild` 全段只读、仅允许字段级内部可变性）**；
   - 全局 `empty_segs` Bitset（仅 512 B）管理预分配及 `cutout` 释放归零的全空段；Seal 期临时 `ConcatenatedModule` 独立从 `seg_id >= make_end_seg` 分配，`reset()` 直接整段丢弃，零 `undo_stack`；
2. **`Module` 热冷拆分（SoA）+ Worker 独占构建 + 双态 N-API 安全 Guard**：
   - 将模块拆分为紧凑热元数据 `ModuleMeta` + `NormalModuleData`（无 `Arc<dyn Module>`）+ 外部/特殊模块 `Arc<dyn Module>`（按 Phase A 热投影 → Phase B 彻底去 `NormalModule` 的 `Arc` 两步平滑落地）；
   - Phase B 中每个 Worker 通过独占的 `WorkerModuleSegments` 直接拿 `&mut` 原地写入与构建模块（无需每槽状态机）；N-API 绑定收敛为 **`Owned`（构建期作用域裸指针守卫，零拷贝原地读写，出回调 RAII 置空）** 与 **`ReadOnly`（由 `ModuleGraph` 统一提供共享 Guard 封装段内只读指针）** 两种安全变体，消除全仓 10 处散落裸指针；
3. **双向 CSR 邻接表与高频伴随表扁平化**：在 `finish_module_graph_pass` 后无条件构建冻结态双向 CSR（直接按 `ModuleIdx(0..N)` 下标访问，无需任何分片映射换算），同步扁平化 `ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`，并将 4 个最热 Seal Pass 切入 `ModuleIdx` + `ModuleMeta` + CSR 内层循环；
4. **线程池大小 + 持久化缓存容量预分配**：冷启动时按 Tokio 线程池 / Worker 池大小（与 `Compiler/metadata` 中记录的 `last_module_count` 缓存 hint 取较大值）预分配初始空 segment，消除启动瞬间的 `next_seg` 竞争与冷段堆分配（`ModuleExecutor` 临时子图仅预分配 1 段，且绝不持久化 `ModuleIdx` 本身）。

### 1.2 非目标（本阶段不做）
- 本 PoC 阶段（Step 1–5）暂不在同一批次内删除 `make` 阶段 `TaskLoop` 调度器（`crates/rspack_core/src/utils/task_loop.rs`），以便独立归因图扁平化、CSR、SoA 与 Worker 独占段模型的收益；但 `SegmentAllocator`、`SegmentVec<T>` 与 `WorkerModuleSegments` 均原生按并发无锁独占段设计，完成 Step 5 后即可在第五节直接**彻底删除 `TaskLoop` 调度器**并切入固定 Tokio Async Worker 池直连并发 `make`；
- Phase A 不破坏对外 `&ModuleIdentifier` 公开方法签名及 `rspack_binding_api` 行为；
- 不将 `ModuleIdx` 写入持久化缓存文件。

### 1.3 仓库开发约束
- **Allocative 反射约束**：所有结构体中的定长数组类型必须使用整数字面量（如 `[Option<V>; 1024]`、`[AtomicPtr<Segment<T>>; 4096]`、`[MaybeUninit<T>; 256]`、`[AtomicU64; 64]`），不可在类型位置使用 `const` 常量名（参见 `crates/rspack_core/src/module_graph/rollback/paged_slots.rs:5`）。
- **测试规范**（见 `AGENTS.md`）：不在普通源码改动中新增散落的 crate 内联 `#[test]` 单元测试，优先复用现有 Rust 测试套件与 `tests/rspack-test/` 集成用例；仅在必要时沿用 `rollback/` 现有数据结构测试模式。
- **构建后再测**：修改 Rust 代码后，运行 JS 测试前必须先 `pnpm run build:binding:dev`（或 `pnpm run build:cli:dev`）；运行性能基准前必须先 `pnpm run build:cli:release`。

---

## 二、数据结构与架构设计

### 2.1 `ModuleIdx(u32)` 与双层 Bitset `SegmentAllocator` / `SegmentVec<T>`

- **新建文件**：
  - `crates/rspack_core/src/module_graph/segment_vec.rs`（`SegmentAllocator`、`OwnedSegSlotAllocator`、`Segment<T>`、`SegmentVec<T>`、`SegmentOverlayTable<V>`、`ModuleBitSet`）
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

#### 2. 段级两态所有权：`SegmentAllocator` 与 `OwnedSegment`
```rust
/// 全局段分配器（所有按 ModuleIdx 索引的表共享同一个 seg_id 空间与段级版本号）
pub struct SegmentAllocator {
  /// 外层全局空段 Bitset（64 * 8B = 512 B，仅 4-8 条 Cache Line）：
  /// - bit = 1: 该 segment 是 make 区间的「全空段」（冷启动预分配空段，或 cutout 彻底删空的段），
  ///            可被某个 Worker 以独占所有权领走写入
  /// - bit = 0: 正被某 Worker 独占 / 已发布冻结（满段或未满旧段）/ 未分配 / 属于 Seal 临时段
  empty_segs: [AtomicU64; 64],
  /// 内层每段 256-bit 存活位图（4096 * 32B = 128 KB），供冻结态读端校验与 cutout 精确析构
  seg_occupied: Box<[[u64; 4]; 4096]>,
  /// 段级版本号（4096 * 4B = 16 KB）：仅当整段被 cutout 清空复用或 Seal reset 时递增，
  /// 无需每槽维护 AtomicU32 即可彻底防止 N-API Guard 的 ABA 问题。
  seg_generations: Box<[u32; 4096]>,
  /// 尚未分配过的最小 seg_id
  next_seg: AtomicU32,
  /// make 阶段结束后的段高水位；Seal 阶段临时模块（ConcatenatedModule）严格从 >= make_end_seg 分配，
  /// 不得从 make 的 empty_segs 领取，从而使 reset() 只需整段丢弃 >= make_end_seg。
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

#### 核心流转（段级两态：`WorkerOwned(&mut)` → `Frozen(&, 仅内部可变)`）
1. **领空段（`acquire_empty_seg`）**：
   - `make` 期：扫描 `empty_segs[0..64]`，用 `trailing_zeros()` 找到置位 bit，通过 `fetch_and(!(1 << bit), AcqRel)` 原子抢占独占权（同一时刻绝无两个 Worker 领走同一段）；若全 0 则 `next_seg.fetch_add(1, AcqRel)` 开启新段。
   - **硬规则**：Worker **只领全空段**（从不以 `&mut` 领走含旧模块的已发布段），彻底杜绝增量 `rebuild` 时其他线程读旧槽与 Worker `&mut` 写新槽的别名冲突。
   - `Seal` 期（`seal_mode == true`）：不读 `empty_segs`，直接从 `next_seg`（`>= make_end_seg`）分配专属 Seal 段。
2. **段内独占写入（纯 Safe Rust `&mut`，零原子、零锁）**：
   - Worker 独占持有该段的 `Box<Segment<T>>`，按 `next_off += 1` 顺序写入槽位，Rust 借用检查器直接保证整个构建期 `&mut` 读写安全；
   - 取消/异常时只需回滚该槽位（未发布给任何其他线程，无并发可见性风险）。
3. **写满即冻结 = `make` 结束冻结（两种退出路径效果完全等价）**：
   - **路径 A（段写满 256 槽）**：Worker 立即将该 `Box<Segment<T>>` 交还并发布到 `SegmentVec::spine[seg_id]`（`Release`），同步写入 `seg_occupied[seg_id]`，随即领下一空段；
   - **路径 B（`make` 阶段结束）**：所有 Worker 把手里剩余未满的尾段同样交还发布到 `SegmentVec::spine[seg_id]`。
   - **冻结契约**：无论满段还是未满尾段，一旦交还发布，即进入 `Frozen` 只读态——**直到下一次 `rebuild`（`cutout` / `reset`）之前，绝不再取出 `&mut`**；外部与 Seal 阶段全程 Wait-Free `&T` 并发直读，极少数冻结后仍需追加的字段（如 `build_result().extend_build_assets`、`cached_source_sizes`）严格通过字段自身的安全内部可变性（`OnceLock` / `DashMap` / `RwLock`）完成。
4. **Watch `cutout` 空段回收与稀疏旧段整理**：
   - `cutout`（单线程，持有 `&mut`）删模块并清掉 `seg_occupied[seg_id]` 对应 bit：
     - 若整段变为全 0（`[0; 4]`）：**立即 `drop` 释放各表对应的 `Segment<T>` 内存归还 OS**，置空 `spine[seg_id]`，递增 `seg_generations[seg_id]`，并把 `empty_segs` 对应 bit 置 `1` 供后续 Worker 以 `Box<Segment<T>>` 独占复用；
     - 若段内仍有存活旧模块：保持 `Frozen` 只读，不放回 `empty_segs`；
     - **防长跑 Watch 碎片膨胀**：单次小改动最多开 1 个新段（~80 KB）；若 dev server 连续数百次小改动导致只读旧段空闲率超过阈值（如 `> 50%` 且稀疏旧段 `> 32` 个），在单线程 `cutout` 间隙做一次轻量段整理即可，平时零开销。
5. **Seal 回滚（`reset_seal_segments`）**：
   - 增量 `rebuild` 执行 `reset()` 时，遍历 `seg_id in make_end_seg..next_seg`：整段释放各表对应的 `Segment<T>`、清空 `seg_occupied[seg_id]`、递增 `seg_generations[seg_id]`、`next_seg.store(make_end_seg)`、`seal_mode = false`。

#### 3. `SegmentVec<T>`（固定外层目录 + 零 `UnsafeCell`）
```rust
pub struct Segment<T> {
  /// 无需 UnsafeCell：段在 Worker 手里是独占 Box<Segment<T>>（纯 &mut），
  /// 写满或 make 结束交还 spine 后即为冻结只读（纯 &T，仅允许 T 的受控内部可变性）。
  slots: [MaybeUninit<T>; 256],
}

pub struct SegmentVec<T> {
  /// 固定 32 KB 外层目录，自身永不扩容；段发布后地址终身不变（永不 realloc）。
  /// Seal 阶段新建 ConcatenatedModule 时，normal_modules 表不会为 Seal 段分配 64 KB 内存。
  spine: Box<[AtomicPtr<Segment<T>>; 4096]>,
}
```
- **极薄安全边界（仅封装在「取段 / 发布段 / 读冻结段」3 处）**：
  - `take_preallocated_or_new(&self, seg_id: usize) -> Box<Segment<T>>`：Worker 凭 `acquire_empty_seg` 拿到的唯一 `seg_id` 取出预分配空段（或新建 `Box<Segment<T>>`），拥有完整 Rust 所有权；
  - `publish_frozen_segment(&self, seg_id: usize, seg: Box<Segment<T>>)`：将写满或收尾的 `Box<Segment<T>>` 转为不可变发布指针 `Release` 存入 `spine[seg_id]`，从此冻结只读直到 `cutout`/`reset`；
  - `get(&self, idx: ModuleIdx) -> Option<&T>`：检查 `spine[seg_id]` 非空（`Acquire`）且槽位有效，**Wait-Free 无锁直读**，仅 2 条位运算 + 2 次指针解引用；
  - `drop_slot(&mut self, idx: ModuleIdx) -> Option<T>` / `drop_segment(&mut self, seg_id: usize)`：仅在单线程独占期（`cutout` / `reset` / `Drop`）按 `seg_occupied` 位图精确析构，杜绝内存泄漏或 double-drop；
  - `preallocate_empty_segments(&mut self, count: usize)`：冷启动时根据「线程池大小 + `Meta.last_module_count`」一次性预先分配 `0..count` 的空 `Box<Segment<T>>`（仅对稠密表调用，稀疏表如 `other_modules` 与 Seal 段保持惰性分配）。

#### 3.1 按线程池大小 + 缓存 Hint 预分配 Segment
冷启动即使没有持久化缓存（`last_module_count == None`），也应按线程池 / Worker 池大小预分配初始空段，避免启动瞬间多个 Worker 争抢 `next_seg` 并在热路径上集中触发大页堆分配：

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

- **预分配动作拆分为两层**：
  1. **逻辑预留（`SegmentAllocator::preallocate_segments(count)`）**：在初始化阶段将 `next_seg` 推进至 `count`，并把 `empty_segs` 的 `0..count` 位置 `1`（`seg_occupied[0..count]` 全 `0`）。后续并发 `make` 启动时，`W` 个 Worker 可直接 1:1 领走初始独占空段，零启动竞争。
  2. **物理空段预分配（仅稠密表）**：对必定高频写入的稠密表预先分配 `count` 个空 `Box<Segment<T>>` 放入空闲段槽——包括 `idx_to_id`、`SegmentModuleStore::metas`、`SegmentModuleStore::modules`（Phase B 为 `normal_modules`）、`ModuleGraphData::module_graph_modules` 的 `base`；**不对 `other_modules`（< 5%）与 Seal 临时段预分配**。
- **内存开销与小项目边界**：
  - 典型 8–16 核机器无缓存冷启动预分配 8–16 段：`metas`（128–256 KB）+ `normal_modules`（0.5–1 MB）+ `module_graph_modules`（128–256 KB），合计仅 **~0.8–1.5 MB**；
  - 若小项目实际未用到全部预分配空段，`make` 结束时未领用的空段继续留在 `empty_segs` 中零分配供后续 `rebuild` 使用，`FrozenAdjacencyCsr::node_count` 按**实际最高非空段 `(highest_non_empty_make_seg + 1) * MODULE_SEG_LEN`**（不超过 `make_end_seg * MODULE_SEG_LEN`）计算，避免小项目浪费 CSR `offsets`。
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
  /// 单线程阶段持有的默认独占空段（后续并发 make 改为每个 Tokio Worker 各自持有）
  active_seg: Option<OwnedSegSlotAllocator>,
}

pub type SharedModuleIndexTable = Arc<RwLock<ModuleIndexTable>>;
```

必须守住的 5 个关键不变量：
1. **整段回收防 ABA（Watch `cutout` 契约）**：
   - `cutout` 删除模块 `idx` 时，**必须同步清空所有按 `ModuleIdx` 索引的伴随表在该 `idx` 上的状态**（`ModuleIndexTable::id_to_idx`、`SegmentModuleStore`、`ModuleGraphModule`、`ExportsInfoArtifact::module_exports_info`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`）；当整段 `live` 计数归零时递增 `seg_generations[seg_id]` 并归还 `empty_segs`，确保新段复用该 `seg_id` 时无任何旧状态残留且旧 N-API Guard 自动失效。
2. **Seal 段与 `make` 段严格隔离**：
   - `ModuleConcatenationPlugin`（`crates/rspack_plugin_javascript/src/plugin/module_concatenation_plugin.rs:2121`）新增的临时 `ConcatenatedModule` 仅在 `seal_mode == true` 下从 `seg_id >= make_end_seg` 分配；`reset()` 整段丢弃并递增对应 `seg_generations`、同步从 `id_to_idx` 移除对应条目，绝不泄漏到下一轮 `make`。
3. **确定性禁令**：
   - `ModuleIdx` 受段分配顺序与空段复用影响，**严禁**用于模块 ID 分配、chunk 排序或 Hash 计算（排序仍按 `ModuleIdentifier` / AST 依赖顺序 / `pre_order_index`）。
4. **`SharedModuleIndexTable` 共享与 `ModuleExecutor` 隔离**：
   - 主 `Compilation` 在 `Compilation::new`（`crates/rspack_core/src/compilation/mod.rs`）创建一份 `SharedModuleIndexTable`（按 `default_prealloc_segments(last_module_count_hint, None)` 预分配初始空段），注入 `build_module_graph_artifact.module_graph`、`exports_info_artifact`、`async_modules_artifact`、`imported_by_defer_modules_artifact`；`IncrementalArtifacts::recover`（`crates/rspack_core/src/artifacts/incremental_artifacts.rs`）跨 rebuild 保持共享同一句柄。
   - `ModuleExecutor`（`crates/rspack_core/src/compilation/build_module_graph/module_executor/mod.rs:61-75`）在 `ModuleExecutor::default()` 中创建独立的 `SharedModuleIndexTable`（固定仅预分配 `1` 段），与主 `Compiler` 编号空间 100% 隔离。
5. **线程池大小 + 持久化缓存容量提示（绝不持久化 `ModuleIdx`）**：
   - 涉及文件：`crates/rspack_core/src/compiler/mod.rs`（`struct Meta` 第 36 行、`store_cache_metadata` 第 244 行、`build_inner` 第 277 行）。
   - 扩展 `Meta` 增加 `last_module_count: u32`、`last_connection_count: u32`，读取时 clamp（如 `min(1_000_000)` / `min(4_000_000)`），与 Tokio 线程池大小共同通过 `default_prealloc_segments` 决定冷启动初始段数，并预分配 `id_to_idx` 与 `PagedSlots` 容量。

---

### 2.2 `Module` 热冷拆分、Worker 独占段构建与双态 N-API `ModuleBindingGuard`

对照 `crates/rspack_core/src/normal_module.rs:84-126` 与全仓约 15 个 `impl Module` 类型（`NormalModule` 占 95%+），将 `ModuleGraphData::modules` 改造为可由 `Arc<RwLock<SegmentModuleStore>>` 共享的 **`SegmentModuleStore`**；整个 `make` 阶段 `build_module_graph_artifact` 本身被 `StealCell` 独占（`crates/rspack_binding_api/src/compilation/mod.rs:64`），外部不可读 `ModuleGraph`，因此**彻底不需要每槽 `SlotState` 状态机**：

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

/// 构建期 JS 回调（buildModule / JS Loader / succeedModule）作用域内指向 Worker 独占段槽位的内部裸指针：
/// `Box<Segment<T>>` 堆地址固定，零拷贝（无需 take/放回 NormalModuleData），
/// 全部 unsafe 封装在 `OwnedModuleGuard` 内部。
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

/// 冻结态只读 Guard（由 `ModuleGraph` 统一提供，内部封装 `SegmentVec` 裸指针直读与生命周期校验）：
/// 必须持 `Weak` 防止 JS 插件缓存 Module 对象钉死旧整图内存；
/// 读时通过 `RwLock::read()` + `seg_generation` 校验防 `cutout`/`reset` UAF 与 ABA。
#[derive(Clone)]
pub struct ReadOnlyModuleGuard {
  pub(crate) store: Weak<RwLock<SegmentModuleStore>>,
  pub idx: ModuleIdx,
  pub seg_generation: u32,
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

#### Phase A → Phase B 两步演进（控制改动面与风险）
- **Phase A（Step 2 ~ Step 4）**：
  - `SegmentModuleStore` 维护 `metas: SegmentVec<ModuleMeta>` + `modules: SegmentVec<ModuleRef>`。
  - `add_module` 写入时同步填充 `ModuleMeta`；4 个热点 Seal Pass 只读 `identifier` / `module_type` / `build_meta` / `factory_meta` / `layer` / `has_top_level_await` / `side_effect_free` 的路径直读 `module_meta_by_idx(idx)`（零 vtable、连续 16 KB 物理页扫描），对外 `&ModuleRef` API 与全部外部插件 100% 兼容。
- **Phase B（Step 5：Worker 独占段构建 + 去 `NormalModule` 的 `Arc` + 双态 N-API 安全 Guard）**：
  - **1. Worker 独占 `Box<Segment>` 原地构建（Rust 侧纯 `&mut`，零状态机）**：
    - 全仓 `impl Module::build` 均只原地修改内部字段（`build_result`、`factory_meta`、`match_resource`、`cached_source_sizes`），不会替换模块类型。
    - `Factorize` 成功并抢占 `id_to_idx` 胜出后，直接在本 Worker 独占的 `WorkerModuleSegments` 里按 `next_off` 占槽写入初始 `ModuleMeta` + `NormalModuleData`（或 `Other`）；
    - 纯 Rust 构建路径（如内置 SWC loader、解析依赖、写入 `build_result`）全部通过 `WorkerModuleSegments` 直接拿 `&mut` 完成，**零锁、零原子、零 `UnsafeCell`**；
    - `ModuleIndexTable::id_to_idx` 的抢占直接兼任去重职责，可移除 `ModuleBuildRegistry::claimed_modules`（`factorize.rs:106`）这张独立并发 `IdentifierDashSet`。
  - **2. 写满即冻结 = `make` 结束冻结（统一只读语义）**：
    - Worker 每写满 256 槽，立即调用 `store.publish_frozen_segment(worker_segs)` 将整段 `Box<Segment>` 移交 `SegmentModuleStore` 冻结，并领下一全空段；
    - `make` 阶段结束时，所有 Worker 将手里剩余未满尾段同样移交 `SegmentModuleStore` 冻结；
    - 冻结后直到下一次 `rebuild`（`cutout` / `reset`），**段内模块彻底只读**（Wait-Free `&T`），极少数冻结后修改点（如 `ModuleExecutor` 结束时 `extend_build_assets`、`cached_source_sizes`）走字段自身内部可变性。
  - **3. 双态 N-API 封装（`Owned` 临时零拷贝守卫 + `ReadOnly` 共享图 Guard，将 `unsafe` 彻底内聚）**：
    - **`Owned` 态（仅构建期 4 处可变回调）**：利用 `Box<Segment<T>>` 堆地址固定的特性，进入 JS `buildModule` / JS Loader / Parallel Worker / `succeedModule` 前用 RAII 作用域守卫包裹指向当前槽位的 `ScopedModulePtr`（**零 `NormalModuleData` 搬运拷贝**）；回调返回（或 unwind）时 RAII 获取写锁将其置为 `None`，彻底杜绝 JS 闭包/`setTimeout` 逃逸导致的 UAF 或数据竞争；同时携带 `fallback: ReadOnlyModuleGuard`，使 JS 插件缓存的 `Module` 对象在段冻结后的 `seal` / `processAssets` / `stats` 阶段自动无缝切换为只读访问；
    - **`ReadOnly` 态（全部只读场景，含 `stillValidModule`、`importModule`、`dataUrl`、`lazyCompilation`、`circularDependency`、`ids`、Seal、Stats）**：由 `ModuleGraph` 统一提供 `ReadOnlyModuleGuard`，内部封装 `SegmentModuleStore` 的段指针直读与 `RwLock::read()` + `seg_generation` 生命周期校验；
    - **收敛全仓 10 处裸指针**：统一替换 `crates/rspack_binding_api/src/module.rs:277` 的 `ModulePointer` 及全部 10 处调用（`interceptor.rs:1301,1322,1341`、`js_loader/context.rs:565,567`、`raw_module/mod.rs:927`、`raw_lazy_compilation.rs:55`、`raw_circular_dependency.rs:156`、`raw_ids.rs:66`）为 `ModuleBindingGuard`；
    - 同步将 `ModuleGraph` 查询返回类型升级为轻量值类型 `ModuleView<'a>`（`Normal(&'a ModuleMeta, &'a NormalModuleData)` / `Other(&'a ModuleMeta, &'a dyn Module)`），适配 `rspack_binding_api` 与 `rspack_stats`。
    - 对外常规只读接口 `module_by_idx` / `module_by_identifier` 天然只读取已发布至 `SegmentModuleStore` 的冻结段（对构建中尚未发布的段返回 `None`），100% 兼容既有以 `module_by_identifier().is_some()` 判断模块构建完成的逻辑（如 `repair/add.rs:76-79`、`graph_updater/mod.rs:38,51`）。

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
   - `add_module_graph_module`（`module_graph/mod.rs:468`）：`make` 期从 Worker 独占空段顺序分配；`seal_mode == true` 时从 Seal 段分配。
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

## 三、分步实施顺序与阶段门禁

建议按以下 5 步分批提交，每步保持全量可编译、可验证：

### Step 1：双层 Bitset `SegmentVec` 基础设施、线程池预分配与缓存容量提示
1. 新增 `crates/rspack_core/src/module_graph/segment_vec.rs`（`SegmentAllocator`、`OwnedSegSlotAllocator`、`Segment<T>`、`SegmentVec<T>`、`SegmentOverlayTable<V>`、`ModuleBitSet`、`default_prealloc_segments`）。
2. 新增 `crates/rspack_core/src/module_graph/module_index.rs`（`ModuleIdx`、`ModuleIndexTable`、`SharedModuleIndexTable`）。
3. 扩展 `PagedSlots` 与 `DenseIdOverlayMap` 缺失方法（`with_flat_capacity`、`live_len`、`iter`、`par_iter_mut` 等）。
4. 接入主 `Compilation` 与 `ModuleExecutor` 各自的独立 `SharedModuleIndexTable`（主编译按 `default_prealloc_segments` 预分配稠密表初始空段，`ModuleExecutor` 仅预分配 `1` 段；确保 `IncrementalArtifacts::recover` 跨 rebuild 一致）。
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

### Step 5（Phase B）：Worker 独占段构建 + `NormalModule` 脱离 `Arc<dyn Module>` + N-API 去裸指针
1. 将 `NormalModule` 拆分为 `ModuleMeta` + `NormalModuleData`，`SegmentModuleStore` 升级为 `Arc<RwLock<SegmentModuleStore>>`，底层存储切换为 `metas: SegmentVec<ModuleMeta>` + `normal_modules: SegmentVec<NormalModuleData>` + `other_modules: SegmentVec<Arc<dyn Module>>`（零 `UnsafeCell`、零每槽 `SlotState`，仅在 `SegmentAllocator` 维护 16 KB 段级 `seg_generations`）。
2. 落地 `WorkerModuleSegments` 独占构建：`Factorize` 抢占胜出后直接在独占 `Box<Segment>` 顺序占槽写入并拿 `&mut` 完成纯 Rust 构建（可同步删除 `ModuleBuildRegistry::claimed_modules`）；写满 256 槽或 `make` 结束时整体交还 `SegmentModuleStore` 冻结（此后直到下次 `rebuild` 全段只读、仅允许字段级内部可变性）。
3. 落地双态 N-API 安全 Guard（`ModuleBindingGuard::{Owned, ReadOnly}`）：构建期 4 处 JS 回调（`buildModule` / JS Loader / Parallel Worker / `succeedModule`）使用 `Owned` 作用域守卫原地零拷贝指向 `Box<Segment>` 槽位（出回调 RAII 置空，并带 `fallback: ReadOnlyModuleGuard` 兼容插件缓存至 Seal）；冻结后全部只读场景统一使用 `ModuleGraph` 提供的 `ReadOnlyModuleGuard`（内部封装段指针直读与生命周期校验），彻底删除 `crates/rspack_binding_api/src/module.rs` 中的 `ModulePointer` 及全仓 10 处散落裸指针；新增轻量值类型 `ModuleView<'a>` 适配 `ModuleGraph` 调用方与 `rspack_stats`。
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
覆盖高模块密度（放大图存储、vtable 与遍历开销）、真实复杂应用（Tree-shaking / Scope Hoisting / CSS）及增量 HMR（验证 `SegmentAllocator` 全空段回收复用、段冻结只读、Seal 段整段释放与 `DenseIdOverlayMap::reset()`）：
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
   并配合 `.agents/skills/rspack-allocative/SKILL.md` 采集 Base / Phase A / Phase B 的 allocative 快照，重点对比 `ModuleGraph`（`SegmentModuleStore`、`ModuleGraphModule`、`FrozenAdjacencyCsr`）、`ExportsInfoArtifact`、`AsyncModulesArtifact` 的字节数降幅与多次 rebuild 后的常驻内存曲线（验证空段回收与阈值整理下无内存增长）。

### 4.3 核心验收口径
- **端到端耗时**：`10000_production-mode`、`arco-pro_production-mode`、`rome_production-mode` 总耗时下降；
- **单 Pass 耗时**：`module_graph_api`、`flag_dependency_exports`、`flag_dependency_usage`、`build_chunk_graph`、`create_concatenate_module` 明显提速；
- **增量 HMR**：`10000_development-mode_hmr` 无退化（`ExportsInfoArtifact` 去除 dev 模式 `checkpoint()` 整表 clone 与 Seal 段整段释放应有正向收益）；
- **内存占用**：`10000_*` 峰值 RSS、`module_graph_rebuild_memory` 表字节数与 `allocative` 图结构内存显著下降（Phase B 进一步消除 `NormalModule` 的 `Arc` 堆碎片），且 `ROTATE=1` 多轮 rebuild 内存平稳、ID 空间有界；
- **安全与确定性**：Phase B 后 `rspack_binding_api` 彻底删除散落的 `ModulePointer` 裸指针，收敛为双态安全封装 `ModuleBindingGuard::{Owned, ReadOnly}`（`Owned` 用 RAII 作用域守卫零拷贝封装构建期可变指针、`ReadOnly` 由 `ModuleGraph` 共享 Guard 封装冻结段指针生命周期）；Rust 构建期全程通过 Worker 独占 `Box<Segment>` 拿 `&mut`（零 `SlotState`、零槽级 `UnsafeCell`）；全量 Rust / JS 测试通过，同配置重复冷构建产物字节级一致。

---

## 五、后续演进衔接（删除 `TaskLoop` 调度器 + 固定 Tokio Async Worker 池直连并发 `make`）

完成本方案（Step 1–5）后，现有 `make` 阶段的 `TaskLoop` 调度器（`crates/rspack_core/src/utils/task_loop.rs`）已**失去存在意义，可直接整体删除**，核心数据结构零返工：

### 5.1 为什么现有 `TaskLoop` 调度器不再有意义
- **原有设计动机消失**：`TaskLoop`（`TaskType::Main` / `TaskType::Background` + `mpsc::unbounded_channel<WorkerMessage>` + `Box<dyn Task<Ctx>>`）存在的唯一前提是 `ModuleGraph`（`&mut TaskContext`）只能单线程写入，不得不把每个模块的构建硬拆成 `FactorizeTask(Bg) → FactorizeResultTask(Main) → BuildTask(Bg) → BuildResultTask(Main) → ProcessDependenciesTask(Main)` 来回跨 channel 接力；同时 `succeed_module` / `still_valid_module` 等异步钩子也被串行卡在单一写者协程里，阻塞其他模块入图。
- **改完后变为纯直线并发流水线**：在 `SegmentAllocator` + Worker 独占 `WorkerModuleSegments` + 并发 `id_to_idx` + Worker 独占 `LocalShard` 就位后，不再存在单写者 `Main` 协程与 `Background` 的割裂。每个模块的构建退化为一条无装箱、无 channel 往返的直线 `async` 流水线：
  ```text
  factorize()
    → 抢占并发 id_to_idx + 从 Worker 独占空段顺序占槽（纯 &mut 写入）
    → build(&mut slot)（纯 Rust 零锁直写；仅 JS 回调窗口用 Owned 作用域守卫零拷贝暴露给 N-API，出回调 RAII 置空）
    → succeed_module / still_valid_module（各 Worker 并发执行，不再串行卡写者）
    → 写满 256 槽立即整段交还 SegmentModuleStore 冻结（与 make 结束冻结等价，此后仅内部可变）
    → 提取并分组依赖（依赖/边/FileCounter 写本 Worker 的 LocalShard）
    → 将子依赖直接推入共享工作队列
  ```

### 5.2 调度器删除与清理清单
1. **彻底删除 `TaskLoop`**：
   - 删除 `crates/rspack_core/src/utils/task_loop.rs`（`Task`、`TaskType`、`TaskResult`、`TaskLoop`、`run_task_loop`）及 `crates/rspack_core/src/utils/mod.rs` 中的 `pub mod task_loop;`；
   - 删除 `crates/rspack_core/src/compilation/build_module_graph/graph_updater/repair/` 中的 `Main`/`Background` 分段任务壳（`FactorizeResultTask`、`BuildResultTask`、`ProcessDependenciesTask` 的 `impl Task` 包装）以及 `ModuleBuildRegistry`（已在 Step 5 被并发 `id_to_idx` 吸收）。
2. **一并解耦全仓唯一另一个调用方 `ModuleExecutor`**：
   - 全仓除 `repair` 外仅 `crates/rspack_core/src/compilation/build_module_graph/module_executor/` 复用 `run_task_loop`（通过 `overwrite.rs` 的 `OverwriteTask` + `downcast_ref` 拦截 `FactorizeResultTask` / `ProcessDependenciesTask` 通知 `ModuleTracker`）；
   - 改为向共享直线 `repair` 流水线注入静态泛型 `RepairObserver`（主编译传入零开销 `NoopObserver`，`ModuleExecutor` 传入 `ExecutorObserver` 驱动 `ModuleTracker` 与 `importModule` 事件循环），同步删除 `module_executor/overwrite.rs`；
   - `ModuleToLazyMake`（lazy barrel 按需展开）改由轻量细粒度并发状态维护，仅极少数命中 barrel 延迟展开的模块触发，不再成为全局串行点。

### 5.3 替代实现：固定 Tokio Async Worker 池 + 双层限流 + 零拷贝收尾
1. **固定逻辑 Worker 池 + 双层限流**（不绑 Tokio OS 线程，规避 TSFN `.await` 跨线程迁移）：
   - `repair` 启动固定 `W = clamp(num_cpus * 2..4, 8, 64)` 个 Tokio Async Worker Task，直接从无锁任务队列（`crossbeam_deque::Injector` + `tokio::sync::Notify`）拉取强类型 `MakeJob`（无 `Box<dyn Task>` 堆分配与虚表分发）；
   - `tokio::sync::Semaphore(num_cpus)` 仅包住纯 CPU 重算段（SWC parse/transform），`.await` TSFN 前释放，实现 JS 线程与 Rust 多核满载重叠；可选增加 TSFN 背压 `Semaphore` 控峰值 RSS；
   - `active_jobs: AtomicUsize` 归零 + `OnceLock<Error>` 控制优雅收尾与错误早停。
2. **每 Worker 独占 `WorkerModuleSegments` + `LocalShard`**：
   - `repair` 启动前调用 `default_prealloc_segments(hint, Some(W))` 确保至少预分配 `W` 个空 segment，启动时每个 Worker 直接 1:1 领走初始独占 `Box<Segment>`（启动零 `next_seg` 竞争、零冷段分配停顿）；
   - 后续每写满 256 槽将整段冻结交还 `SegmentModuleStore`，再通过 `SegmentAllocator::acquire_empty_seg()` 领下一空段——256 次模块写入仅摊销 1 次 `empty_segs` CAS，彼此天然隔开 16–64 KB 物理页（零伪共享、零 realloc、Rust 侧纯 `&mut`）；
   - 高频细粒度产出（`StagedEdge`、`FactorizeInfo`、`built_module_ids`、`FileCounter` 增量）写入 Worker 独占的 `LocalShard`（纯 `Vec::push`）；
   - 仅 `ModuleIndexTable::id_to_idx` 升级为并发无锁哈希表（如 `papaya::HashMap`），`insert_if_vacant(id, idx)` 一步完成去重抢占与分配 `ModuleIdx`。
3. **零拷贝收尾**：
   - `repair` 结束时所有 Worker 将剩余未满尾段统一交还 `SegmentModuleStore` 冻结（与写满交还完全一致，此后直到下次 `rebuild` 全段只读、仅允许字段级内部可变性），直接由各 Worker 的 `LocalShard` 并行压平构建本文设计的 `FrozenAdjacencyCsr` 与 4 路并行归并 `FileCounter`。
