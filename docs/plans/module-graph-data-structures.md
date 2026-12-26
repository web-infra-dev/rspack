# Rspack ModuleGraph 扁平化核心数据结构与内存布局设计

> 本文档是 Rspack 扁平化与全阶段并发改造系列架构文档之一，聚焦**核心数据结构、内存布局、生命周期不变量与安全封装**。
>
> 配套文档：
> - 总执行方案与 Benchmark：[module-graph-flat-plan.md](./module-graph-flat-plan.md)
> - `ResolvedModuleEffect` 规则级去重合并（可先行独立合入 `main`）：[normal-module-slim-plan.md](./normal-module-slim-plan.md)
> - `NormalModule` `[AtomicU32; 2]` 体积缓存 + `OnceBox<NormalModuleExtra>` 扩展冷槽（可先行独立合入 `main`）：[normal-module-once-box-plan.md](./normal-module-once-box-plan.md)
> - Make 阶段并发架构：[make-parallel-architecture.md](./make-parallel-architecture.md)
> - Seal 阶段并发架构：[seal-parallel-architecture.md](./seal-parallel-architecture.md)
> - 去 Webpack 硬隔离的流式流水线架构：[streaming-pipeline-architecture.md](./streaming-pipeline-architecture.md)
> - 公开 API 裁撤清单与流式替代模型：[streaming-pipeline-api-removals.md](./streaming-pipeline-api-removals.md)
> - 独立替代/终态方案（`build_results` 独立拆表 + 静态 `struct Module` + `enum ModuleKind` 内存布局对比）：[module-static-enum-build-result-table-plan.md](./module-static-enum-build-result-table-plan.md)

---

## 一、现状结构性开销与设计目标

当前 Rspack 的 `ModuleGraph` 中，`DependencyId` 与 `ModuleGraphConnectionId` 已完成向稠密 `u32` 下标 + `PagedSlots` / `DenseIdOverlayMap` 的扁平化迁移，但仍存在四处核心结构性开销：
1. `ModuleIdentifier`（`Ustr`）仍是 `ModuleGraphData::{modules, module_graph_modules}` 及高频伴随表（`ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`、遍历 `visited` 集合等）中的哈希表键；
2. `ModuleGraphModule` 为每个模块单独堆分配两个 `FxHashSet<ModuleGraphConnectionId>`（`outgoing_connections` / `incoming_connections`），造成大量碎堆分配与遍历指针跳转；
3. 占比 95%+ 的 `NormalModule` 均以独立的 `Arc<dyn Module>` 堆对象存储，Seal 期每次读取 `build_meta`、`module_type`、`layer`、`factory_meta` 都要经历 `Arc` 指针追逐 + vtable 虚调用，且热字段与 `loaders` / `request` / `parser_and_generator` 等冷字段混排；
4. N-API 模块绑定（`crates/rspack_binding_api/src/module.rs:277`）仍依赖 10 处 `NonNull<dyn Module>` 裸指针桥接构建期与子图访问，并与 `Arc<dyn Module>` 强耦合。

**核心设计原则**（`parking_lot`、`smallvec`、`rustc-hash` 已在 `crates/rspack_core/Cargo.toml` 中，仅引入 `papaya` 提供无锁并发 `id_to_idx`）：
- **单一 `Segment(256)` 物理页原语同时服务 Make 与 Seal**：`make` 期由全局唯一 `Arc<MakeArena>`（`Box<[OnceLock<Box<RawSegment<NormalModule>>>; 4096]>` + `AtomicUsize`）承接所有 `NormalModule` 新段，每个 Tokio OS 工作线程通过 `thread_local!` 轻量游标同步占槽，将 95%+ 热路径 `NormalModule` 直接原地构造为跨线程有所有权的 `BoxModule::Normal(OwnedNormalSlot)`（0 `Box<NormalModule>`、0 `Arc<dyn Module>`、无 `enum` 包装）；<5% 外部工厂模块零改动沿用 `Box<dyn Module>` → `ModuleRef(Arc<dyn Module>)` 按需存入旁侧稀疏表 `other_modules: SegmentVec<ModuleRef>`（2 KB/段）；`make` 结束单次 `Arc::try_unwrap(arena)` 零拷贝转回 0-`unsafe` 的 `StealCell<Box<Segment<NormalModule>>>` 并单遍并行投影 `16 B` 热表 `ModuleMeta`（4 KB/段）；`seal` 期基图冻结只读 `&`，各产出 Artifact 按同一 `ModuleIdx` / `Segment(256)` 切片并发 `&mut` 原地写；
- **零 `realloc`、零伪共享、整页卡死且冻结态 `SegmentVec` 0 `unsafe`**：`SegmentVec<T>` 外层目录直接采用 `Box<[StealCell<Box<Segment<T>>>; 4096]>`（借 `Option<Box<_>>` niche 优化恰好 32 KB），`Segment<T>` 为纯粹的 `#[repr(transparent)] struct Segment<T>(pub [Option<T>; 256])`（零额外元数据字段、严丝合缝对齐 16 KB / 64 KB 整页、避免 `mimalloc` +8 B 跨档浪费、Rust 原生自动 `Drop`、`#[derive(Allocative)]` 开箱即用）；全仓 `unsafe` 仅收敛在 `OwnedNormalSlot`（< 80 行，可 Miri 验证）与构建期 JS 回调的 `ModuleBindingGuard::Owned`；
- **不破坏确定性与增量回滚**：`ModuleIdx` 永不持久化、严禁用于影响产物结果的排序或哈希；Seal 临时段与 `make` 段物理隔离，`reset()` 整段丢弃。

### 仓库开发约束
- **Allocative 反射约束**：所有结构体中的定长数组类型必须使用整数字面量（如 `[Option<V>; 1024]`、`[StealCell<Box<Segment<T>>>; 4096]`、`[OnceLock<Box<RawSegment<T>>>; 4096]`、`[Option<T>; 256]`），不可在类型位置使用 `const` 常量名（参见 `crates/rspack_core/src/module_graph/rollback/paged_slots.rs:5`）；冻结态 `Segment<T>` 与 `SegmentVec<T>` 不含 `AtomicPtr` / `MaybeUninit` / `UnsafeCell`，可直接 `#[derive(Allocative)]` 开箱即用。

---

## 二、`ModuleIdx(NonZeroU32)`、`StealCell` 分段容器与 `MakeArena`

- **规划落点**：
  - `crates/rspack_core/src/module_graph/segment_vec.rs`（`SegmentAllocator`、`Segment<T>`、`RawSegment<T>`、`SegmentVec<T>`、`MakeArena`、`TlsCursor`、`OwnedNormalSlot`、`SegmentOverlayTable<V>`、`ModuleBitSet`）
  - `crates/rspack_core/src/module_graph/module_index.rs`（`ModuleIdx`、`ModuleIndexTable`、`SharedModuleIndexTable`）
  - 在 `crates/rspack_core/src/module_graph/mod.rs` 导出并 re-export。

### 2.1 紧凑位打包 `ModuleIdx(NonZeroU32)` 与统一页长

高 12 位（`bit 20..31`）仅存放**铸造 `ModuleIdx` 那一刻即确定、全生命周期永不再变**的热属性（绝不放 `build()` 之后才确定或钩子可变的字段，如 `has_top_level_await` / `esm` / `factory_meta`），同时借助 `module_type` 高频热分类 1-based 编码（`1..=7` 永不为 0）白嫖标准库 `NonZeroU32` niche，使 **`Option<ModuleIdx>` 恰好 4 B**：

```text
31        30..29         28         27..25             24..20       19..8         7..0
+---------+--------------+----------+------------------+------------+-------------+----------+
| is_seal | module_kind  | has_layer| hot_type (1..=7) |  reserved  |   seg_id    |  offset  |
|  1 bit  |    2 bit     |  1 bit   | 3 bit (永不为 0)  |   5 bit    |   12 bit    |  8 bit   |
+---------+--------------+----------+------------------+------------+-------------+----------+
```

```rust
pub const MODULE_SEG_SHIFT: u32 = 8;
pub const MODULE_SEG_LEN: usize = 1 << MODULE_SEG_SHIFT; // 256
pub const MODULE_SEG_MASK: u32 = (MODULE_SEG_LEN as u32) - 1;
/// 4096 段 * 256 = 1,048,576 个模块；固定外层 spine 仅 4096 * 8B = 32 KB
pub const MODULE_MAX_SEGS: usize = 4096;
pub const MODULE_SLOT_MASK: u32 = 0x000F_FFFF; // 低 20 位: (seg_id << 8) | offset（紧邻 bit 20..24 保留段，未来可无缝向上扩 seg_id）
pub const MODULE_TYPE_SHIFT: u32 = 25;         // bit 25..27 (3 bit, 1..=7 永不为 0 -> NonZeroU32 niche)
pub const MODULE_HAS_LAYER_BIT: u32 = 1 << 28; // bit 28 (1 bit, 创建后 0 处修改)
pub const MODULE_KIND_SHIFT: u32 = 29;         // bit 29..30 (2 bit: Normal/External/Context/Other)
pub const MODULE_IS_SEAL_BIT: u32 = 1 << 31;   // bit 31 (1 bit: 0 = make 持久化模块, 1 = seal 临时模块)
const _: () = assert!(MODULE_SEG_LEN == 256);
const _: () = assert!(MODULE_MAX_SEGS == 4096);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ModuleKindBits {
  Normal = 0,
  External = 1,
  Context = 2,
  Other = 3,
}

/// 3 bit 高频模块大类（1-based 编码 `1..=7` 永不为 0，Wasm / MF / Custom 等冷类型统一归 `Other(7)` 回落读 `ModuleMeta::module_type`）：
/// `1..=3` 连续排列，使 `is_js_like()` 退化为单条无符号比较 `tag <= 3`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum HotModuleType {
  JsAuto = 1,
  JsEsm = 2,
  JsDynamic = 3,
  Css = 4,   // Css / CssModule / CssAuto / CssGlobal
  Asset = 5, // Asset / AssetInline / AssetResource / AssetSource / AssetBytes
  Json = 6,
  Other = 7, // Wasm / Runtime / Remote / ProvideShared / Custom 等冷类型
}

/// 高 12 位打包不可变热标签、低 20 位为紧凑连续槽位坐标的 4 B 句柄：
/// - 内部使用 `NonZeroU32`（因 `HotModuleType` 1..=7 永不为 0），`size_of::<Option<ModuleIdx>>() == 4 B`；
/// - 严禁实现 `Deref<Target = u32>`，所有 CSR / BitSet / DenseIdOverlayMap 下标一律显式走 `slot_index()`（1 条 AND 指令）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModuleIdx(std::num::NonZeroU32);

impl ModuleIdx {
  #[inline]
  pub const fn from_parts(
    seg_id: u32,
    offset: u16,
    hot_type: HotModuleType,
    has_layer: bool,
    kind: ModuleKindBits,
    is_seal: bool,
  ) -> Self {
    debug_assert!((seg_id as usize) < MODULE_MAX_SEGS);
    debug_assert!((offset as usize) < MODULE_SEG_LEN);
    let raw = (seg_id << MODULE_SEG_SHIFT)
      | (offset as u32)
      | ((hot_type as u32) << MODULE_TYPE_SHIFT)
      | if has_layer { MODULE_HAS_LAYER_BIT } else { 0 }
      | ((kind as u32) << MODULE_KIND_SHIFT)
      | if is_seal { MODULE_IS_SEAL_BIT } else { 0 };
    // SAFETY: `HotModuleType` in `1..=7` guarantees bits 25..27 are non-zero.
    Self(unsafe { std::num::NonZeroU32::new_unchecked(raw) })
  }

  /// 低 20 位紧凑槽位下标（0..1,048,576），用于 CSR offsets / ModuleBitSet / DenseIdOverlayMap
  #[inline]
  pub const fn slot_index(self) -> usize {
    (self.0.get() & MODULE_SLOT_MASK) as usize
  }

  #[inline]
  pub const fn seg_id(self) -> usize {
    ((self.0.get() >> MODULE_SEG_SHIFT) & 0xFFF) as usize
  }

  #[inline]
  pub const fn offset(self) -> usize {
    (self.0.get() & MODULE_SEG_MASK) as usize
  }

  /// 1 条符号位指令判断是否为 Seal 临时模块（如 ConcatenatedModule），无需读 `make_end_seg`
  #[inline]
  pub const fn is_seal(self) -> bool {
    (self.0.get() as i32) < 0
  }

  #[inline]
  pub const fn has_layer(self) -> bool {
    (self.0.get() & MODULE_HAS_LAYER_BIT) != 0
  }

  #[inline]
  pub const fn kind_bits(self) -> u8 {
    ((self.0.get() >> MODULE_KIND_SHIFT) & 0x3) as u8
  }

  #[inline]
  pub const fn is_normal(self) -> bool {
    self.kind_bits() == ModuleKindBits::Normal as u8
  }

  /// 1..=7 高频大类：`is_js_like()` 仅 `<= 3`，`is_js_esm()` / `is_css_like()` / `is_asset_like()` 均 0 访存直判
  #[inline]
  pub const fn hot_module_type(self) -> u8 {
    ((self.0.get() >> MODULE_TYPE_SHIFT) & 0x7) as u8
  }

  #[inline]
  pub const fn is_js_like(self) -> bool {
    self.hot_module_type() <= HotModuleType::JsDynamic as u8
  }
}
```

- **高 12 位设计收益与边界**：
  - **`is_seal`（bit 31）**：1 条指令识别 Seal 临时模块，CSR 与 `SegmentOverlayTable` 无需读 `make_end_seg` 即可瞬间分流（亦支持未来将 Seal 段切入独立小 `seal_spine`）；
  - **`module_kind`（bit 30..29）+ `has_layer`（bit 28）+ `hot_module_type`（bit 27..25，仅 3 bit）**：全仓审计 `module_type` 与 `layer` 创建后均 **0 处修改**；高频的 `is_normal()` / `is_js_like()`（`<= 3`）/ `is_js_auto()` / `is_js_esm()` / `is_css_like()` / `is_asset_like()` / `has_layer()` 彻底 **0 内存访存**（直接把 `kind`、`layer`、`module_type` 从 `ModuleMeta` 中剔除省下 25 B！），Wasm / MF / Custom 等极少数冷类型或显式开启 `layer` 时再按 `idx.is_normal()` 回落读 `normal_modules` / `other_modules`；
  - **`reserved`（bit 24..20，紧邻 `seg_id`）**：足足保留 **5 bit**，未来既可向下无缝连续扩展 `seg_id`（突破 100 万模块上限，无需挪动任何高位标签），也可向上切分给新的不可变热标志；
  - **`seg_gen` 不占 `ModuleIdx`**：N-API 侧由 `ReadOnlyModuleGuard` 持有完整 `seg_generation: u32` + `identifier` 彻底防 ABA（不会像 3–4 bit 那样快速回绕）。

#### 统一 `SEG_LEN = 256` 下的跨表 OS 页与 `mimalloc` 2 的幂次对齐账本（2 万模块参考）

| 表 | 单槽大小 (`Option<T>`) | 寻址指令 | 每段（256 个）字节数 | OS 页与 `mimalloc` 对齐（4K x86 / 16K Apple） | 2 万模块段数 |
| --- | --- | --- | --- | --- | --- |
| `metas: SegmentVec<ModuleMeta>`（热，`make` 末投影） | **`16 B`**（4 个/Cache Line） | `offset << 4` | **`4 KB`** | **1 页** / 1/4 页（`mimalloc` 4 KB 整档 0 碎片） | ~79 段（共 ~316 KB） |
| `normal_modules: SegmentVec<NormalModule>`（95%+ 热本体） | **`128 B`**（2 条 Cache Line） | `offset << 7` | **`32 KB`** | **8 页** / **2 页**（`mimalloc` 32 KB 整档 0 碎片） | ~79 段（共 ~2.5 MB） |
| `other_modules: SegmentVec<ModuleRef>`（<5% 冷/Seal 稀疏表） | **`8 B`**（8 个/Cache Line） | `offset << 3` | **`2 KB`** | `mimalloc` 2 KB 整档（纯 `Normal` 段不分配；Seal `Concatenated` 段仅占 2 KB） | 极稀疏（通常 1~10 段） |
| `ModuleGraphModule`（CSR 后） | ~64–96 B | — | **16–24 KB** | 对齐页边界 | ~79 段 |
| `ExportsInfo` 映射 | 4 B | `offset << 2` | **1 KB** | — | ~79 段 |

### 2.2 段级两态所有权：`SegmentAllocator`、`MakeArena` 与系统线程 TLS 游标

```rust
/// 全局段分配器（所有按 ModuleIdx 索引的表共享同一个 seg_id 空间、段级存活计数与段级版本号）
/// 彻底删除原设计的 `empty_segs: [AtomicU64; 64]` 与 `seg_occupied: Box<[[u64; 4]; 4096]>`（立省 128 KB）：
/// - 空段分配改为 O(1) `Vec<u32>` pop/push，无需扫描 64 个 atomic word；
/// - `Segment<T>` 与 `RawSegment<T>` 内不再携带 `live: u16` / `seg_id: u16`，保证严格整页（16 KB / 64 KB）零跨档浪费：
///   `make` 期间仅由本线程 `TlsCursor` 本地维护 `next_off`，`make` 结束后统一由 `seg_live: Box<[u16; 4096]>`
///   （全图仅 8 KB，被 `bodies` / `metas` / `module_graph_modules` 共享）与 `partial_segs` 记录空位与存活数。
pub struct SegmentAllocator {
  /// `make` 区间的「全空段（seg_live == 0）」空闲栈（仅由 Watch cutout 删空整段后回收压入）：
  /// 供并发线程在 TLS 游标首次领段或写满换段时 O(1) pop；冷启动为空时配合原子计数直接走无锁 `next_seg.fetch_add(1)`。
  empty_segs: parking_lot::Mutex<Vec<u32>>,
  empty_seg_count: AtomicU32,
  /// 各段存活槽位计数（4096 * 2B = 8 KB，跨所有同坐标表共享）：
  /// `make` 期间不读写此表；`make` 结束单遍冻结/投影时顺手填入，供后续 `partial_segs` 记录空位与 Watch `cutout` 归零释放。
  seg_live: Box<[u16; 4096]>,
  /// 记录 `0 < seg_live[seg_id] < 256` 的半满旧段（含未满尾段与 cutout 后产生空位的段）：
  /// 仅在单线程小改动 Watch rebuild 时（直接持 `&mut spine`，无需 steal）原地回填 `None` 空槽；
  /// 并发路径绝不复用半满段，防止与同段内未变更的父模块/lazy barrel 并发读写冲突。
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

/// 单次 `make` 期间唯一的新段所有权账本（全轮仅 1 个 `Arc<MakeArena>`，直接承载纯强类型 `RawSegment<NormalModule>`，无 `enum` 包装）：
/// - 采用固定定长不搬迁数组 `Box<[OnceLock<Box<RawSegment<NormalModule>>>; 4096]>`（64 KB）
///   + `seg_ids: Box<[AtomicU16; 4096]>`（8 KB，外置 `seg_id` 让 `RawSegment<NormalModule>` 保持纯粹的 256 * 128 B = 32 KB 整页大小）
///   + `next_idx: AtomicUsize` 无锁自增索引；
/// - **启动仅逻辑预留槽位、不预分配物理内存**：`make` 启动前单线程一次性预留前 `W` 个逻辑槽位（`reserved_seg_ids`，
///   `W = tokio_num_workers.clamp(1, 64)`，优先复用 Watch `empty_segs`，不足则一次性推进 `next_seg` 并将 `next_idx`
///   初始化为 `W`），`segs[0..W]` 保持空 `OnceLock`（0 字节物理堆分配）；各 OS 线程凭进程内一次性静态编号 `thread_slot`
///   直接零原子认领 `(arena_idx = t, seg_id = reserved_seg_ids[t])`，避免启动瞬间所有线程争抢同一个 atomic；
/// - 先通过 `OnceLock::set(raw_seg)` 定址，再从 `OnceLock::get()` 派生各槽位 `slot_ptr`：
///   `Box<RawSegment>` 一旦定址永不搬迁、绝不触发 Stacked Borrows `Unique/noalias` retag，
///   异常中断时由 Rust 自动 `Drop` 释放全部段，零手写 `Drop`；
/// - `make` 结束单次 `Arc::try_unwrap(arena)` 即可运行时证明全进程已无任何在途 `OwnedNormalSlot`，
///   随后遍历 `0..next_idx`：已分配的 `Some(raw_seg)` 零拷贝转回 `Box<Segment<NormalModule>>` 插回 `normal_modules.spine`，
///   顺手记录 `seg_live[seg_id]` 并将未满段记入 `partial_segs`；
///   小项目未触碰的预留逻辑槽位（`None`）零内存浪费，直接把 `reserved_seg_ids[t]` 回收进 `empty_segs`（或回退尾部 `next_seg`）。
pub struct MakeArena {
  pub session_id: u64,
  /// 启动前单线程逻辑预留的首段 `seg_id` 表（仅整数，0 字节物理段预分配；`ModuleExecutor` 可为空）
  reserved_seg_ids: smallvec::SmallVec<[u32; 64]>,
  segs: Box<[std::sync::OnceLock<Box<RawSegment<NormalModule>>>; 4096]>,
  /// 外置记录 `segs[i]` 对应的 `seg_id`（4096 * 2B = 8 KB，仅 make 期间存在，避免污染 `RawSegment` 整页大小）
  seg_ids: Box<[std::sync::atomic::AtomicU16; 4096]>,
  /// 初始值为 `reserved_seg_ids.len()`；仅在线程写满首段换第 2 段（或 `thread_slot >= reserved.len()`）时才自增
  next_idx: AtomicUsize,
}

/// 每个 Tokio OS 工作线程 `thread_local!` 上的轻量写入游标（不含任何 `Box` 所有权）：
/// - `thread_slot`: 当前 OS 线程首次参与 `make` 时从全局 `NEXT_THREAD_SLOT: AtomicUsize` 获取的一次性稳定编号（跨 rebuild 终身复用，0 原子）；
/// - 只在 `NormalModuleFactory` 构造 `NormalModule`（去重前置检查通过后）同步占槽（~2 ns，绝不跨 `.await`）时访问；
/// - 仅存 `Weak<MakeArena>` + `session_id`：绝不在常驻 Tokio 线程里钉死内存、不阻止 `Arc::try_unwrap`、
///   彻底隔离多 `Compiler` / `ModuleExecutor` 并发；
/// - 写满 256 槽时无需“放回全局 store”（建段时已定址在 `MakeArena::segs[i]` 中），直接领下一全空段覆写游标即可。
struct TlsCursor {
  thread_slot: usize,
  session_id: u64,
  arena: Weak<MakeArena>,
  seg_id: u32,
  seg_ptr: NonNull<RawSegment<NormalModule>>,
  next_off: u16, // 0..=256，本 OS 线程单调递增（支持同线程未跨 await 的 LIFO 尾槽回退）
}
```

#### 段级两态生命周期流转（`MakeArena(RawSegment + OwnedNormalSlot)` → `Frozen(StealCell<Box<Segment>>, 仅内部可变)`）
1. **启动预留逻辑槽位（0 内存分配）+ 按需 `mimalloc` 建段定址**：
   - **启动逻辑预留（单线程，0 字节物理堆分配）**：进入 `make` 前一次性从 `empty_segs` / `next_seg` 逻辑预留 `W = tokio_num_workers.clamp(1, 64)` 个段号写入 `arena.reserved_seg_ids`，并将 `arena.next_idx` 初始化为 `W`（`segs[0..W]` 仍为空 `OnceLock`，不预分配任何 `RawSegment` 内存）；
   - **首段零原子认领**：并发 `make` 启动瞬间，各 Tokio OS 线程 `t = tls.thread_slot`（`t < W`）首次建段时**完全不碰 `next_seg` / `next_idx` / `empty_segs`**，直接零原子拿走专属槽位 `(arena_idx = t, seg_id = reserved_seg_ids[t])`，调用 `mimalloc` v3（`local_dynamic_tls`）原地 `Box::new(RawSegment::empty())` 分配，将 `seg_id` 写入 `arena.seg_ids[t]` 并通过 `arena.segs[t].set(raw_seg)` 定址；
   - **后续换段（错峰低争用）**：仅当某线程写满首段 256 个模块（或溢出线程 `t >= W` / `ModuleExecutor`）时，才走常规路径拿号（冷启动 `empty_seg_count == 0` 直接 `next_seg.fetch_add(1, AcqRel)`，Watch 回收空段时 `empty_segs.pop()`）+ `i = next_idx.fetch_add(1, Relaxed)` + 写 `arena.seg_ids[i]` + `mimalloc` 按需 `Box::new(RawSegment::empty())`（2 万模块全量仅 ~80 次，耗时 `< 0.1 ms`，分配线程 = 首写线程，NUMA/Cache 本地性最优）；
   - **并发硬规则**：并发 `make` 期**只从 `empty_segs` 领全空段**，且活跃段绝不提前放入全局 `spine`（`spine[seg_id]` 保持 `StealCell::empty()`）——一方面避免跟 Watch `cutout` 后未变更父模块 / `lazy barrel` 的只读段冲突，另一方面从结构上保证 `spine` 内永远只有已冻结只读段，绝无边写边读 Data Race；
   - **单线程小改动可选快路径**：若 Watch 改动极小（如 `< 64` 模块）走单线程 `&mut` rebuild，可直接持 `&mut spine` 对 `partial_segs` 调用 `try_write()` 原地回填 `None` 空槽（无需新开段）；
   - `Seal` 期（`seal_mode == true`）：不读 `empty_segs` / `partial_segs`，直接从 `next_seg`（`>= make_end_seg`）分配专属 Seal 段。
2. **`NormalModule` 原地占槽与跨线程独占构建（`BoxModule::Normal(OwnedNormalSlot)`，0 `Box<NormalModule>`）**：
   - 最新 `main`（PR #18255）将 `NormalModule::new(id, data)` 收敛为由 5 个内置模块类型插件（JS / CSS / Asset / JSON / AsyncWasm）在 `create_module_class` 中调用 `NormalModule::create_identifier(&data, modifiers)` 后构造；提供统一的 `pub(crate) fn new_boxed(id, data) -> BoxModule` 在内部直接在 `MakeArena` 上占槽分配（5 个内置插件零感知）：
     - 常规路径先用 `NormalModule::create_identifier(...)` 查并发 `id_to_idx / claimed` 去重（80–90% 重复边当场早退，连 `NormalModule` 构造与 `SideEffectsFlagPlugin::nmf_module` 都不再重复跑），胜出者通过当前 OS 线程 `TlsCursor` 同步占槽直接写入 `Some(normal)`，返回 **`BoxModule::Normal(OwnedNormalSlot)`**；
     - 极少数 `DelegatedPlugin` / `LazyCompilationPlugin` 在 `nmf.hooks.module` 中替换 `*module = Other(...)` 或纯副作用 `EsmImport` 判定 `Deferred` 导致 `OwnedNormalSlot::drop` 时：先 `*slot_ptr = None`，若仍在同一 OS 线程且恰好为当前 `TlsCursor` 尾槽（`tls.next_off == off + 1`），立即 `tls.next_off -= 1` **LIFO 回收尾槽**，0 空洞；
   - 之后整个 `build()` / `run_loaders()`（`RunnerContext::module` 直接就是 `OwnedNormalSlot`）/ `succeed_module()` 全程只通过 `slot_ptr` 读写，**再也不碰 TLS**；外部工厂 / 14 个非 `NormalModule` 模块完全不进 `MakeArena`，原封不动走 `BoxModule::Other(Box<dyn Module>)` → `ModuleRef(Arc<dyn Module>)` 按需存入 `other_modules`；
   - 取消/报错/panic unwind 时：`OwnedNormalSlot::drop` 见 `committed == false` 自动将 `*slot_ptr = None` 释放该模块，且持有 `Arc<MakeArena>` 兜底绝不 UAF。
3. **`make` 结束单次 `Arc::try_unwrap` 冻结 + 并行投影 `16 B` `ModuleMeta`**：
   - `make` 所有构建任务结束后，单线程 `&mut` 执行 **1 次 `Arc::try_unwrap(arena)`**（成功即运行时强证明全进程已无任何在途 `OwnedNormalSlot`）；
   - 遍历 `i in 0..next_idx`：读取 `seg_id = *arena.seg_ids[i].get_mut() as usize`，对已分配的 `segs[i].into_inner() == Some(raw_seg)`（本轮所有写满段 + 已触碰过的 Tokio OS 线程未写满尾段），通过 `#[repr(transparent)]` 零拷贝转为 0-`unsafe` 的 `Box<Segment<NormalModule>>` 直接插回 `normal_modules.spine[seg_id] = StealCell::new(seg)`（2 万模块仅 ~80 次指针写入，< 1 µs）；同步记录 `allocator.seg_live[seg_id]`（在单遍投影 `ModuleMeta` 时顺手统计），若 `0 < live < 256` 则登记进 `allocator.partial_segs` 记录空位；对小项目未用到的预留逻辑槽位（`i < reserved_seg_ids.len()` 且 `segs[i]` 为 `None`），零内存开销，直接将 `reserved_seg_ids[i]` 回收进 `empty_segs`（或回退连续尾部的 `next_seg`）；少量外部工厂模块（`BuiltModule::Arc(ModuleRef)`）按需写入稀疏的 `other_modules`（纯 `NormalModule` 段在 `other_modules` 中完全不分配段内存）；
   - 紧接着对本轮新增/变更的 `seg_id` 集合单遍并行扫描已冻结的 `normal_modules` / `other_modules` 段，**一次性投影生成 `metas.spine[seg_id]`**（`16 B/槽`，2 万模块仅拷贝 **316 KB**，多核 `< 0.1 ms`；增量 Watch 仅投影新增段，微秒级）——因为整个 `make` 期新构建模块的 `ModuleMeta` 基本用不到，彻底省去 `make` 期双段同步；
   - **冻结契约**：段一旦归还 `spine` 即进入 `Frozen` 只读态——**直到下一次 `rebuild`（`cutout` / `reset`）之前，绝不再取出 `&mut`**；外部与 Seal 阶段全程零锁零原子 `&T` 直读（`spine[seg_id].try_read()`），极少数冻结后仍需追加的字段（如 `build_result().extend_build_assets`、`cached_source_sizes`）严格通过字段自身的安全内部可变性（`OnceLock` / `DashMap` / `RwLock`）完成。
4. **Watch `cutout` 空段回收与稀疏旧段整理**：
   - `cutout`（单线程，持有 `&mut`）将 `slots[off].take()` 置为 `None` 并递减 `allocator.seg_live[seg_id] -= 1`：
     - 若 `allocator.seg_live[seg_id] == 0`：**立即 `drop` 释放各表对应的 `Segment<T>` 内存归还 OS**，将 `spine[seg_id]` 置空（`StealCell::empty()`），递增 `seg_generations[seg_id]`，并把 `seg_id` 压入 `empty_segs` 供后续并发复用；
     - 若 `0 < allocator.seg_live[seg_id] < 256`：保持 `Frozen` 只读留在 `spine`，记录进 `partial_segs`（供单线程小改动快路径或碎片统计，绝不放入 `empty_segs`）；
     - **防长跑 Watch 碎片膨胀**：并发路径下单次小改动最多开 1 个新段（~80–96 KB）；若 dev server 连续数百次小改动导致 `partial_segs` 空闲率超阈值（如 `> 50%` 且 `> 32` 段），在单线程 `cutout` 间隙做一次轻量段整理即可，平时零开销。
5. **Seal 回滚（`reset_seal_segments`）**：
   - 增量 `rebuild` 执行 `reset()` 时，遍历 `seg_id in make_end_seg..next_seg`：置空 `spine[seg_id]` 自动整段释放 `Box<Segment<T>>`、清零 `seg_live[seg_id]`、递增 `seg_generations[seg_id]`、`next_seg.store(make_end_seg)`、`seal_mode = false`。

### 2.3 `Segment<T>`、`RawSegment<T>` 与 `SegmentVec<T>`（严格整页、冻结态 0 `unsafe`）

```rust
/// 冻结态段（用于全局 `spine`，纯粹的 256 槽定长数组，0 `UnsafeCell`、0 `unsafe` 读取、`#[derive(Allocative)]` 开箱即用）：
/// 不携带 `live: u16` / `seg_id: u16`，全部卡死 2 的幂次整页/整档大小（`ModuleMeta` 恰好 4,096 B = 4 KB，
/// 瘦身后 `NormalModule` 恰好 32,768 B = 32 KB，`other_modules` 的 `ModuleRef` 恰好 2,048 B = 2 KB），`mimalloc` 0 字节跨档浪费。
#[repr(transparent)]
#[derive(Debug)] // + #[derive(Allocative)] 开箱即用
pub struct Segment<T> {
  /// 无需 MaybeUninit / 外部 seg_occupied 位图：
  /// ModuleMeta（借 Ustr niche 16 B）、NormalModule（借 BuildResultState / FactoryMeta niche 128 B）、
  /// ModuleRef（Arc<dyn Module> 8 B）、ModuleGraphModule 放进 Option<T> 均 0 字节额外膨胀；
  /// ExportsInfo(u32) 内部改用 NonMaxU32 同样保持 4 B 零膨胀；
  /// 使用 `[const { None }; 256]` 初始化，Drop 由 Rust 自动精确析构。
  pub slots: [Option<T>; 256],
}

/// `make` 活跃期使用的透明等价包装（仅 `MakeArena` 内部可见，外部与 Seal 不可见）：
/// 同样不携带 `seg_id: u16`（外置在 `MakeArena::seg_ids` 中），保持严格整页大小；
/// `#[repr(transparent)]` + `UnsafeCell` 的 `#[repr(transparent)]` 保证与 `Segment<T>` 100% 同布局，
/// `make` 末 `Arc::try_unwrap(arena)` 后可单向零拷贝转回 `Box<Segment<T>>`，且异常时自动 Drop 槽内元素。
#[repr(transparent)]
pub struct RawSegment<T> {
  pub slots: [std::cell::UnsafeCell<Option<T>>; 256],
}

// SAFETY: `MakeArena` 通过每 OS 线程单调递增的 `TlsCursor::next_off` 保证每个 `(raw_seg, off)` 至多派发
// 1 个独占写者 `OwnedNormalSlot`，且 `RawSegment` 在 `make` 期间绝不放进对外只读 `spine`。
unsafe impl<T: Send> Sync for RawSegment<T> {}

/// 极简单字段分段容器（无 `prealloc_pool`，无需预分配空段池）：
/// 全局分配器为 `mimalloc` v3（`crates/rspack_allocator/Cargo.toml`），各线程按需直接 `Box::new` 分配 256 槽段，
/// 2 万模块全量仅 ~80 次分配（< 0.1 ms）、无锁、同线程本地性更优且小项目零空段浪费。
#[derive(Debug)] // + #[derive(Allocative)] 开箱即用
pub struct SegmentVec<T> {
  /// 固定 32 KB 外层目录：StealCell<Box<Segment<T>>> 内部为 Option<Box<_>>，
  /// 借 NonNull niche 优化每槽恰好 8 B（4096 * 8 B = 32 KB），与 AtomicPtr 同体积但 0 unsafe！
  /// 并发 make 期间 spine 全程只读（&spine），Seal 临时段按需分配并在 reset() 时整段释放。
  spine: Box<[StealCell<Box<Segment<T>>>; 4096]>,
}
```

*(扩展 `crates/rspack_core/src/utils/steal_cell.rs` 新增 2 个极简安全辅助方法：`StealCell::empty() -> Self { Self(None) }` 与 `StealCell::restore(&mut self, value: T)`。)*

**2 个核心操作**：
- `restore_frozen_segment(&mut self, seg_id: usize, seg: Box<Segment<T>>)`：`make` 结束 `Arc::try_unwrap(arena)` 后将每个 `Box<RawSegment<T>>` 通过 `#[repr(transparent)]` 单向零拷贝转回 `Box<Segment<T>>` 一次性放回 `spine[seg_id]`，从此冻结只读直到 `cutout`/`reset`；
- `get(&self, idx: ModuleIdx) -> Option<&T>`：`self.spine[idx.seg_id()].try_read()?.slots[idx.offset()].as_ref()`——**100% Safe Rust、零锁、零原子、零裸指针**，仅 2 条位运算 + 2 次解引用。

### 2.4 `SegmentOverlayTable<V>` 与 `ModuleBitSet`

- **`SegmentOverlayTable<V>`**（替代 `OverlayMap<ModuleIdentifier, ModuleGraphModule>`）：
  - 字段：`base: SegmentVec<V>`（持久化 `make` 段）、`overlay: Option<FxHashMap<ModuleIdx, OverlayValue<V>>>`（或 `DenseIdOverlayMap<ModuleIdx, V>`）、`checkpointed: bool`。
  - Seal 期修改已有模块（`seg_id < make_end_seg`，如 `code_splitter` 写 `depth`/`pre_order_index`、`SideEffectsFlagPlugin` 改边）按需写入 `overlay`；
  - Seal 期新增 `ConcatenatedModule`（`seg_id >= make_end_seg`）直接写入 Seal 段（或 `overlay`），`reset()` 一键清空 `overlay` 并整段释放 `>= make_end_seg`。
- **`ModuleBitSet`**：
  - 结构：`words: Vec<u64>`（并发写场景可对应 `AtomicModuleBitSet { words: Vec<AtomicU64> }`）。
  - 因为 `ModuleIdx` 天然是紧凑 `0..max_idx`（无高 8 位稀疏前缀），**无论是跨 rebuild 的 `AsyncModulesArtifact` / `ImportedByDeferModulesArtifact`，还是单次 Seal 的 `visited` / `CodeSplitter::available_modules` / `FrozenAdjacencyCsr::{modified_out, modified_in}`，全部共用同一套位图原语**。

### 2.5 `ModuleIndexTable` 与 5 大关键不变量

```rust
pub struct ModuleIndexTable {
  pub allocator: SegmentAllocator,
  /// 正向查表：ModuleIdentifier -> ModuleIdx，直接采用 `papaya::HashMap` + `rustc_hash::FxBuildHasher`：
  /// - `papaya` 提供全无锁并发读/插/扩容，彻底消除 `DashMap` 分片锁竞争，最大化多核 `make` 去重并行度；
  /// - `FxBuildHasher` 对 `ModuleIdentifier`（`Ustr`）以极低开销打散高低位，契合 `papaya` SwissTable 风格的 h1/h2 tag 分布；
  /// - 无需单独的 `idx_to_id` 反查表——`ModuleMeta::identifier` 已位于 64 B 热段首字段，`module_id_by_idx(idx)` 直读即可。
  id_to_idx: papaya::HashMap<ModuleIdentifier, ModuleIdx, rustc_hash::FxBuildHasher>,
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
   - 主 `Compilation` 在 `Compilation::new`（`crates/rspack_core/src/compilation/mod.rs`）创建一份 `SharedModuleIndexTable`，注入 `build_module_graph_artifact.module_graph`、`exports_info_artifact`、`async_modules_artifact`、`imported_by_defer_modules_artifact`；`IncrementalArtifacts::recover`（`crates/rspack_core/src/artifacts/incremental_artifacts.rs`）跨 rebuild 保持共享同一句柄。
   - `ModuleExecutor`（`crates/rspack_core/src/compilation/build_module_graph/module_executor/mod.rs:61-75`）在 `ModuleExecutor::default()` 中创建独立的 `SharedModuleIndexTable`，与主 `Compiler` 编号空间 100% 隔离（各段均由 `mimalloc` 按需分配，无预分配浪费）。
5. **持久化缓存容量提示（绝不持久化 `ModuleIdx`，仅服务连续扩容结构）**：
   - 涉及文件：`crates/rspack_core/src/compiler/mod.rs`（`struct Meta` 第 36 行、`store_cache_metadata` 第 244 行、`build_inner` 第 277 行）。
   - 扩展 `Meta` 增加 `last_module_count: u32`、`last_connection_count: u32`，读取时 clamp（如 `min(1_000_000)` / `min(4_000_000)`），仅用于预留会 `rehash` / `realloc` 的连续容器容量（`id_to_idx` 与 `PagedSlots::with_flat_capacity`）；`SegmentVec` 本身永不 `realloc`，直接由 `mimalloc` 按需并发分配。

---

## 三、`Module` 热冷拆分（SoA）与双态 N-API 安全 Guard

对照 `crates/rspack_core/src/normal_module.rs:84-126` 与全仓约 15 个 `impl Module` 类型（`NormalModule` 占 95%+），将 `ModuleGraphData::modules` 改造为可由 `Arc<RwLock<SegmentModuleStore>>` 共享的 **`SegmentModuleStore`**。由于整个 `make` 阶段 `build_module_graph_artifact` 本身被 `StealCell` 独占（`crates/rspack_binding_api/src/compilation/mod.rs:64`），外部不可读 `ModuleGraph`，因此**彻底不需要每槽 `SlotState` 状态机**。

### 3.1 去 `enum` 三纯表：`16 B` `ModuleMeta` + `128 B` `NormalModule` + 稀疏 `other_modules`

> **前置独立瘦身组合（均可独立提 PR 合入 `main`）**：
> 1. **`ResolvedModuleEffect`（`-96 B`）**（[normal-module-slim-plan.md](./normal-module-slim-plan.md)）：将只读的 `module_type`（16 B）+ `effect_indices`（40 B）+ `loaders`（24 B）+ `loader_metadata`（16 B）+ `extract_source_map`（8 B）5 合 1 为规则级去重的 `Arc<ResolvedModuleEffect>`（8 B）；
> 2. **`[AtomicU32; 2]` + `OnceBox<NormalModuleExtra>` + 删 `debug_id`（`-160 B`）**（[normal-module-once-box-plan.md](./normal-module-once-box-plan.md)）：用双槽 `cached_source_sizes: [AtomicU32; 2]`（8 B）替代 `SourceSizeCache`（128 B），用 `OnceBox<NormalModuleExtra>`（8 B）按需承载冷字段 `asset_filename_override`（40 B）；
> 3. **8 B 瘦指针字符串（`-40 B`）**：`pub type ModuleLayer = Atom;`（`Option<Atom>` `24 B → 8 B`）+ `raw_request: Atom`（`16 B → 8 B` 短串内联/重复导入串去重）+ `request / user_request: Option<ThinStr>`（基于工作区现成 `triomphe::ThinArc<(), u8>`，`16 B → 8 B` 无锁非驻留随模块释放）；
> 4. **静态 `Option<FactoryMeta>`**：将 `RstestPlugin::optimize_dependencies`（`crates/rspack_plugin_rstest/src/plugin.rs:187`）唯一一处 Seal 期越界写 `factory_meta` 迁入 `SideEffectsStateArtifact`，`FactoryMetaStore(AtomicU8)` 退化为纯静态 `Option<FactoryMeta>`（1 B `Copy`，提供 252 个 niche 位）。

```rust
/// 无损位打包的 `BuildMeta`（`8 B -> 4 B`，6 个 Option<bool> 12b + default_object 2b + exports_type 3b = 仅 17 bit，余 15 bit 预留）
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PackedBuildMeta(pub u32);

/// 构建完成（`module.finish()` 或 `ModuleBuildCache::restore`）后从 `BuildInfo` 单向投影的不可变 1-bit 标量标志（2 B）：
/// 仅包含 `finish()` 后永不再变的纯布尔位（如 `STRICT`、`CACHEABLE`、`INLINE_EXPORTS`、`HAS_DIRECT_EVAL`、
/// `NEED_CREATE_REQUIRE`、`MODULE`、`MODULE_EXPORTS_ACCESSED_FALSE`、`HAS_CONCATENATION_BAILOUT` 等），绝不承载可变集合或堆对象。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BuildInfoFlags(pub u16);

/// 极致紧凑热元数据（剔除已折叠进 `ModuleIdx` 高 12 位的 `kind` / `has_layer` / `hot_type`，冷 `module_type` / `layer` 回落读本体表；
/// 实测 **精确 16 B = 1/4 条 Cache Line**，1 条 64 B Cache Line 容纳 4 个模块，寻址退化为 `offset << 4`；
/// 借 `ModuleIdentifier(Ustr)` `NonNull` niche，`size_of::<Option<ModuleMeta>>() == 16 B`，单 4 KB 段严格容纳 256 个，5 万模块仅 800 KB 常驻 L2 Cache）：
#[derive(Debug, Clone, Copy)] // + #[derive(Allocative)]
pub struct ModuleMeta {
  pub identifier: ModuleIdentifier,         // 0..8   (8 B, Ustr NonNull niche，兼作唯一 idx -> id 反查表)
  pub build_meta: PackedBuildMeta,          // 8..12  (4 B, 17-bit 无损打包全部 8 个 BuildMeta 属性)
  pub build_info_flags: BuildInfoFlags,     // 12..14 (2 B)
  pub factory_meta: Option<FactoryMeta>,    // 14..15 (1 B, 声明态 side_effect_free)
  pub source_types_bits: u8,                // 15..16 (1 B, 静态 SourceType 位图)
}

/// 瘦身后的纯强类型 `NormalModule`（rustc 实测 `size_of::<NormalModule>() == size_of::<Option<NormalModule>>() == 128 B` = 整 2 条 Cache Line，
/// 寻址 `offset << 7`，单段 256 槽 = 32 KB = x86 8 页 / Apple 2 页 / mimalloc 32 KB 整档 0 碎片；
/// 所有必填字段保持非空强类型，不塞外部模块，无需任何冗余 enum ModuleBody 包装）：
/// - Line 0 (0..64 B):  id(8) + context(8) + request:Option<ThinStr>(8) + user_request:Option<ThinStr>(8)
///                      + raw_request:Atom(8) + layer:Option<Atom>(8) + resource_data:Arc<ResourceData>(8) + match_resource:Option<Box<ResourceData>>(8)
/// - Line 1 (64..128 B): effect:Arc<ResolvedModuleEffect>(8) + extra:OnceBox<NormalModuleExtra>(8)
///                       + parser_and_generator:Box<dyn ParserAndGenerator>(16) + build_result:ModuleBuildResultState(16)
///                       + cached_source_sizes:[AtomicU32; 2](8) + factory_meta:Option<FactoryMeta>(1 + 7 tail padding)

/// 强类型 `NormalModule` 槽位所有权句柄（24 B，`Send + 'static + DerefMut<Target = NormalModule>`，< 80 行 unsafe，可 Miri 验证）：
/// - 最新 `main`（PR #18255）由 5 个内置模块类型插件在 `create_module_class` 调用 `NormalModule::new_boxed(id, data)` 直接分配在 `MakeArena` 上；
/// - 直接作为 `RunnerContext::module`（彻底删除 `Box<NormalModule>` 与 `ModuleBody` 枚举），构建期零 `downcast`、零 enum 分支、免改 `rspack_loader_runner`；
/// - 正常 `finish()` 调用 `commit()` 置 `committed = true` 就地冻结（0 次 `Arc::from(Box)` 分配）；
/// - 中途出错 / 取消 / 被 `Delegated` 或 `LazyCompilation` 替换 / `Deferred` 时 `Drop` 自动 `*slot_ptr = None`，
///   若仍在同一 OS 线程且为 `TlsCursor` 尾槽（`tls.next_off == off + 1`）则顺手 `tls.next_off -= 1` LIFO 回收尾槽。
pub struct OwnedNormalSlot {
  arena: Arc<MakeArena>,
  slot_ptr: NonNull<Option<NormalModule>>,
  idx: ModuleIdx,
  committed: bool,
}
// SAFETY: `TlsCursor` 保证每个 `slot_ptr` 仅由唯一 `OwnedNormalSlot` 独占读写；`arena` 保证 `RawSegment` 存活且永不搬迁。
unsafe impl Send for OwnedNormalSlot {}
unsafe impl Sync for OwnedNormalSlot {}

/// 升级后的 `BoxModule`（极简 2 变体，24 B，`Deref<Target = dyn Module>` + `DerefMut`）：
pub enum BoxModule {
  /// 95%+ 热路径：全部直接分配在 `MakeArena` 槽位上的 inline `NormalModule`（0 `Box`、0 `Arc`）
  Normal(OwnedNormalSlot),
  /// <5% 外部工厂 / 插件模块：原封不动走原有 `Box<dyn Module>` -> `Arc<dyn Module>`，外部 crate 0 改动
  Other(Box<dyn Module>),
}

/// `BoxModule::finish()` 返回的轻量移交结果：
pub enum BuiltModule {
  /// 95%+ `NormalModule`：`build_result_mut().finish()` + `slot.commit()` 就地冻结，仅回传 `ModuleIdx`（0 分配）
  CommittedNormal(ModuleIdx),
  /// <5% 外部工厂模块：照旧 `Arc::from(boxed)`，入图时按需写入稀疏表 `other_modules`
  Arc(ModuleRef),
}

/// 零堆分配寄存器借用句柄（由 `SegmentModuleStore::get(idx)` 按 `idx.is_normal()` 0 访存路由返回，实现 `Deref<Target = dyn Module>` + `as_normal()`）：
#[derive(Clone, Copy)]
pub enum ModuleBorrowed<'a> {
  Normal(&'a NormalModule),
  Other(&'a ModuleRef),
}

/// 基于统一 ModuleIdx 坐标的冻结态无 `enum` 三纯表模块仓库：
/// 段一旦交还此仓库，直到下一次 rebuild（cutout / reset）均保持只读，仅允许字段级安全内部可变性。
pub struct SegmentModuleStore {
  /// 1. 通用热元数据表（16 B/槽，每段 4 KB = x86 1 页，`make` 结束冻结后单遍并行投影生成，专供 Seal 高频图遍历）
  pub metas: SegmentVec<ModuleMeta>,

  // --- Phase A（Step 2 ~ Step 4，零破坏外部插件，先拿 80% 遍历与缓存收益）---
  pub modules: SegmentVec<ModuleRef>,

  // --- Phase B（Step 5，去 enum ModuleBody 三纯表：借助 idx.is_normal() 零访存直接分流）---
  // /// 2. 95%+ 热本体表：纯粹强类型 NormalModule（128 B/槽，每段 32 KB = Apple 2 页 / x86 8 页）
  // pub normal_modules: SegmentVec<NormalModule>,
  // /// 3. <5% 冷/合成模块稀疏表：8 B/槽，每段仅 2 KB！纯 NormalModule 段不分配（0 B）；
  // ///    Seal 期几千个临时 ConcatenatedModule 仅在此表分配 2 KB 段（normal_modules 段为 0 B，较混装省 16 倍内存）
  // pub other_modules: SegmentVec<ModuleRef>,
}
```

- **Phase A → Phase B 平滑演进**：
  - **Phase A**：维护 `metas: SegmentVec<ModuleMeta>`（`16 B` 热表，4 KB/段）+ `modules: SegmentVec<ModuleRef>`；热点 Seal Pass 直读 `module_meta_by_idx(idx)`，对外 `&ModuleRef` API 与全部外部插件 100% 兼容。
  - **Phase B**：通过 `NormalModule::new_boxed(id, data)` 收口 5 个内置模块类型插件的 `create_module_class`（PR #18255），引入 `MakeArena`（直接持 `RawSegment<NormalModule>`）+ Tokio OS 线程 `TlsCursor` + `OwnedNormalSlot`：
    - `BoxModule` 收缩为 `{ Normal(OwnedNormalSlot), Other(Box<dyn Module>) }`；`RunnerContext::module` 直接改为 `OwnedNormalSlot`；`NormalModule::build_owned(slot, ctx)` 零拷贝进出 `RunnerContext`（`rspack_loader_runner` 与 `js_loader/context.rs:565` 零改动）；
    - **14 个非 `NormalModule` 类型与 `trait Module::build(self: Box<Self>)` 全部 0 行改动**，继续走 `BoxModule::Other(Box<dyn Module>)` → `other_modules: SegmentVec<ModuleRef>`；
    - `SegmentModuleStore` 收敛为无 `enum` 三纯表 `metas` + `normal_modules` + `other_modules`：查 `NormalModule` 直接 `normal_modules.get(idx)`，通用查询按 `idx.is_normal()` 返回寄存器借用 `ModuleBorrowed<'a>`。
- **进入 `other_modules` 的全量路径与 14 种模块清单（源码审计）**：
  *(注：全仓 40+ 个 `RuntimeModule` 仅存于 `compilation.runtime_modules` 与 `ChunkGraph`，从不进入 `ModuleGraph`，JS 插件在 N-API `factorize`/`createModule` 中亦恒返 `Ok(None)` 无法注入自定义 JS `Module`。)*
  1. **专用 `ModuleFactory` 分发（Make 期，不经 `NormalModuleFactory`，8 种）**：`ContextModule`（动态目录导入）、`SelfModule`（模块自引用）、`CssModule`（`CssExtractRspackPlugin` 虚拟提取模块）、`DllModule`、`ContainerEntryModule` / `FallbackModule` / `ProvideSharedModule`（MF）、`RscEntryModule`（RSC）；
  2. **`NormalModuleFactory` 前置拦截（Make 期，建 `NormalModule` 前短路返回，不触碰 `MakeArena`，5 种）**：`ExternalModule`（`ExternalsPlugin` `factorize`）、`RawModule`（`ResolveResult::Ignored` / `IgnorePlugin`）、`RemoteModule` / `ConsumeSharedModule`（MF `factorize`/`create_module`）、`DelegatedModule`（无 `scope` 时 `factorize`）；
  3. **`NormalModuleFactory` 后置替换（Make 期，`nmf.hooks.module` 中替换 `*module = Other(...)`，触发 `OwnedNormalSlot::drop` 同线程 LIFO 尾槽回退，仅 2 处）**：`LazyCompilationProxyModule`（Dev 懒编译代理）、`DelegatedModule`（带 `scope` 模式）；
  4. **Seal 期临时合成（`seg_id >= make_end_seg`，Watch `reset()` 整段释放，仅 1 种）**：`ConcatenatedModule`（`ModuleConcatenationPlugin` Scope Hoisting，生产构建数量最多，但全部集中在专属 Seal 段的 `2 KB` `other_modules` 段中，`normal_modules` 对应段 0 分配）。
  - **14 种模块与 `NormalModule` 的字段重合度审计（为何独立放 `other_modules` 而非混入 `NormalModule`）**：
    - **14/14 全部重合的仅 3 个 `impl_module_state!` 底座字段**（`identifier` 8 B + `factory_meta` 1 B + `build_result` 16 B = `25 B`），其中 Seal 热标量（`identifier` / `factory_meta` / `build_meta` / `build_info_flags`）已统一抽入全图共有的 `16 B` `ModuleMeta`，遍历时无需追 `other_modules` 指针；
    - **部分出现或同名异构字段**：`layer`（仅 6/14 有，`ModuleLayer = Atom` 后同步降至 8 B）、`context`（仅 5/14 有）、`request` / `readable_identifier` / `lib_ident`（`ExternalModule` 为 `ExternalRequest` 枚举，9 种模块直接存预拼好的死 `String`，与 `NormalModule` 动态 `contextify` 不同构）；
    - **`NormalModule` 核心业务字段重合度为 `0/14`（0%）**：`resource_data`、`match_resource`、`effect`（`loaders` / `rule_options` / `effect_indices`）、`parser_and_generator`、`raw_request`、`extra` 在全部 14 种模块中均不存在，因此用稀疏 `8 B` `ModuleRef` 表隔离最干净；
    - **附：`ConcatenatedModule` 顺手去 `SourceSizeCache`（`-120 B`）**：`ConcatenatedModule::size()`（`concatenated_module.rs:748-759`）对子模块 `size` 求和完全不依赖 `source_type`，改为构造期预存 `cached_size: f64`（8 B）后可整文件删除全仓不再使用的 `utils/source_size_cache.rs`。
- **`ModuleMeta` 延迟投影策略（`make` 期几乎零使用）**：
  - 核对 `crates/rspack_core/src/compilation/build_module_graph/` 全部读点，本轮新建模块在 `make` 期全程直接通过手里的 `BoxModule` 访问本体，不会回查图上的 `ModuleMeta`（`make` 期唯一查 `module_by_identifier` 的是 `cutout` 后未改动旧父模块与少量 `lazy barrel`，前者早已冻结在 `spine`，后者可缓存必要字段）；
  - 因此 `make` 期**只维护 `normal_modules` / `other_modules`**，等 `make` 结束 `Arc::try_unwrap(arena)` 冻结进 `spine` 后，在 `freeze_adjacency()` 旁单遍并行扫描本轮新增段投影生成 `16 B` `metas`（2 万模块仅 316 KB，多核 `< 0.1 ms`；增量 Watch 仅投影本轮新增段，微秒级），从根源上消除双段同步与 `succeed_module` / errored `build_meta` 回填漏刷风险。
- **`ModuleBuildResult` 缓存边界与 SSOT 约束（绝不把 `build_result` 放入 `ModuleMeta`）**：
  - **缓存载体完整保留**：`#[cacheable] struct ModuleBuildResult`（`crates/rspack_core/src/module.rs:106-119`）是 `ModuleBuildCache`（`module_build_cache.rs:56,72,112,127`）实际存储与复用的完整单元——内存缓存直接通过 `Arc::clone` 与 `Module` 零拷贝共享 `Arc<ModuleBuildResult>`，持久化缓存直接整块序列化/反序列化，命中时 `restore_build_result(Arc<ModuleBuildResult>)` 整体注入。既不能将 `BuildMeta` / `BuildInfo` 从 `ModuleBuildResult` 中拆离，也不能将 `build_result: ModuleBuildResultState`（16 B 堆指针）提进 `ModuleMeta`（否则既破坏 15 个 `impl Module` / 独立插件 crate 的 `self.build_result` 契约，又会把 `ModuleMeta` 撑爆 16 B / 4 KB 热段且引入堆间接跳转）。
  - **SSOT 留模块本体，`ModuleMeta` 仅做冻结后单向标量投影**：`build_result: ModuleBuildResultState` 原封不动保留在 `NormalModule` 与各 `Other` struct 中作为唯一真相源，缓存层零改动。全仓所有 `build_result_mut()` / `build_info_mut()` 写入均严格发生在 `module.finish()` 之前（含 `build_module`、`module.build()`、`succeed_module` 以及 `repair/build.rs:96-99` 的 errored `build_meta` 回填），`finish()` 或缓存命中 `restore_build_result()` 后 `Arc<ModuleBuildResult>` 进入不可变态（仅剩 `assets` / `snapshot` 内部可变性）；`make` 末单遍投影时从已冻结的 `build_result` 按值提取 `PackedBuildMeta`（4 B）与 `BuildInfoFlags`（2 B）写入 `ModuleMeta`，即可让 Seal 热循环零解引用直读。

### 3.2 双态 N-API 安全封装：`ModuleBindingGuard`

```rust
/// 构建期 JS 回调（buildModule / JS Loader / succeedModule）作用域内指向构建中模块的内部裸指针：
/// 对 `Normal(OwnedNormalSlot)`，`MakeArena::segs[i]` 中 `Box<RawSegment<NormalModule>>` 定址永不搬迁，零拷贝直指槽内 `NormalModule`；
/// 对 `Other(Box<dyn Module>)`，在回调作用域内直指堆上 `dyn Module`，全部 unsafe 封装在 `Owned` 守卫内部。
pub(crate) struct ScopedModulePtr(NonNull<dyn Module>);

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
| `ModuleGraphData::module_index_table` | 无 | `SharedModuleIndexTable` | 统一持有 `SegmentAllocator` 与 `id_to_idx` 正向映射（反查直读 `ModuleMeta::identifier`） |
| `ModuleGraphData::modules` | `RollbackMap<ModuleIdentifier, ModuleRef, ...>` | `SegmentModuleStore` | `StealCell` 分段 `SegmentVec`（0 `unsafe`）；满段只读冻结；Seal 段 `reset()` 整段释放；热点字段零 vtable |
| `ModuleGraphData::module_graph_modules` | `OverlayMap<ModuleIdentifier, ModuleGraphModule, ...>` | `SegmentOverlayTable<ModuleGraphModule>` | 共享同一 `ModuleIdx` 坐标，消除双层哈希查表 |
| `ModuleGraphConnection` | 仅存 `module_identifier` / `original_module_identifier` | 增加 `module_idx: ModuleIdx`、`original_module_idx: Option<ModuleIdx>` | 图遍历直接拿 `ModuleIdx` 跳转，彻底跳过 `id_to_idx` |
| `ModuleGraphModule` 邻接表 | `FxHashSet<ModuleGraphConnectionId>` × 2 | `CompactConnectionSet`（`<= 32` 内联 `SmallVec<[ModuleGraphConnectionId; 4]>`，`> 32` 升级 `FxHashSet` 防超高入度模块 `cutout` 退化）+ 冻结态 `FrozenAdjacencyCsr` | 消除 95%+ 模块的 `2 * N` 碎堆哈希表 |
| `ModuleGraphData::frozen_adjacency` | 无 | `Option<FrozenAdjacencyCsr>` | 在 `finish_module_graph_pass` 后**无条件**构建，`reset()` 时清空 |
| `dependencies` / `connections` / `dependency_id_to_*` | 已有 `PagedSlots` / `DenseIdOverlayMap` | 保留不变，补 `with_flat_capacity` 预留容量 | 减少连续 `Vec` 扩容拷贝（由 `Meta` hint 驱动） |

### 4.2 冻结态双向 CSR（按 `idx.slot_index()` 低 20 位直接索引）

```rust
#[derive(Debug, Default)]
pub struct FrozenAdjacencyCsr {
  /// = (highest_non_empty_make_seg + 1) * MODULE_SEG_LEN（不超过 make_end_seg * MODULE_SEG_LEN），
  /// 精确覆盖全部活跃 make 节点，避免为 Watch 回收后的尾空段浪费 offsets 空间。
  pub node_count: usize,
  pub out_offsets: Vec<u32>,                    // len = node_count + 1
  pub out_edges: Vec<ModuleGraphConnectionId>,  // 节点 idx 的出边: out_edges[out_offsets[idx.slot_index()]..out_offsets[idx.slot_index() + 1]]
  pub in_offsets: Vec<u32>,                     // len = node_count + 1
  pub in_edges: Vec<ModuleGraphConnectionId>,   // 节点 idx 的入边: in_edges[in_offsets[idx.slot_index()]..in_offsets[idx.slot_index() + 1]]
  /// Seal 期发生过邻接表增删的少量节点（按 `idx.slot_index()` 索引），读取时回退到 overlay；
  /// Seal 期新增的 ConcatenatedModule 凭 `idx.is_seal()`（bit 31 符号位 1 条指令）零访存直接走 overlay。
  pub modified_out: ModuleBitSet,
  pub modified_in: ModuleBitSet,
}
```

### 4.3 CSR 冻结时机与全量图修改入口（避坑清单）

1. **无条件冻结**：
   - 现有 `module_graph.checkpoint()` 在 `crates/rspack_core/src/compilation/build_module_graph/pass.rs:96-104` 仅在开启 `IncrementalPasses::BUILD_MODULE_GRAPH` 时调用。
   - **`module_graph.freeze_adjacency()` 与新增段 `ModuleMeta` 投影必须在 `run_build_module_graph_phase` 的 `finish_module_graph_pass(compilation).await?` 之后无条件调用**（同时将 `allocator` 切换为 `seal_mode = true` 并记录 `make_end_seg`），确保生产模式冷构建同样走 CSR 与 `ModuleMeta` 热段。
   - 构建 CSR 时，每个节点的出边/入边切片按 `ModuleGraphConnectionId` 排序，保证下游 100% 确定性。
   - `ModuleGraph::reset()` 清空 `frozen_adjacency = None`、调用 `reset_seal_segments()` 整段丢弃 `>= make_end_seg` 的临时模块，并 reset 各 overlay。
2. **必须同步 `ModuleIdx` 与 CSR 脏标记的全部图修改入口**：
   - `add_module_graph_module`（`module_graph/mod.rs:468`）：`make` 期由 `MakeArena` + OS 线程 `TlsCursor` 分配；`seal_mode == true` 时从 Seal 段分配。
   - `add_module`（`module_graph/mod.rs:602`）：`make` 期 `NormalModule` 只需提交 `OwnedNormalSlot`（返回 `BuiltModule::CommittedNormal(idx)`），外部工厂模块以 `BuiltModule::Arc(module_ref)` 按需写入稀疏表 `other_modules`，`16 B` `ModuleMeta` 统一在 `make` 末冻结时按新增段单遍并行投影；`seal_mode == true`（`ConcatenatedModule`）同步写入 Seal 段的 `other_modules`（2 KB/段）与 `metas`（4 KB/段）。
   - `set_resolved_module`（`module_graph/mod.rs:768`）：填充 `ModuleGraphConnection::{module_idx, original_module_idx}`；冻结态下标脏。
   - `do_update_module`（`module_graph/mod.rs:1128`，`SideEffectsFlagPlugin`）：更新 `connection.module_idx`，对旧/新目标节点标 `modified_in`。
   - `move_module_connections`（`module_graph/mod.rs:512`）：更新 `original_module_idx` / `module_idx`，对 `old_module`、`new_module` 标 `modified_out` / `modified_in`。
   - `batch_copy_connections`（`module_graph/mod.rs:923`，`ModuleConcatenationPlugin`）：更新 `original_module_idx`，对源标 `modified_out`、对目标标 `modified_in`。
   - `batch_set_connections_original_module`（`module_graph/mod.rs:1206`）：同步更新 `original_module_idx`。
   - `batch_set_connections_module`（`module_graph/mod.rs:1218`）：同步更新 `module_idx`。
   - `batch_add_connections`（`module_graph/mod.rs:1230`）与 `batch_remove_connections`（`module_graph/mod.rs:1254`）：按非空 `outgoings`/`incomings` 标脏。
   - `revoke_dependency` / `revoke_module`（`module_graph/mod.rs:369, 430`）：在 `cutout` 阶段将 `slots[off]` 置为 `None` 并递减 `allocator.seg_live[seg_id] -= 1`，同步清空伴随 Artifact 中对应 `idx` 的状态；若 `allocator.seg_live[seg_id] == 0` 则整段释放并压回 `empty_segs`。
3. **对外兼容与内部高速接口**：
   - 保留全部 `&ModuleIdentifier` 公开方法（内部查一次 `module_idx(id)` 转发）；
   - 新增内部高速接口：`module_idx`、`module_id_by_idx`（直读 `ModuleMeta::identifier`）、`module_meta_by_idx`、`module_by_idx`、`module_graph_module_by_idx`、`outgoing_connection_ids_by_idx`（未标脏且 `idx < node_count` 直返 `&[ModuleGraphConnectionId]` CSR 切片）、`incoming_connection_ids_by_idx`、`get_outgoing_connections_by_idx`、`get_incoming_connections_by_idx`。
4. **内存统计更新**：
   - 扩展 `ModuleGraph::dense_storage_stats()`（`crates/rspack_core/src/module_graph/mod.rs:216`）与 `xtask/benchmark/examples/module_graph_rebuild_memory.rs`，统计 `modules`（含 `metas` / `bodies` 活跃段数与字节数）、`module_graph_modules`、`frozen_adjacency`。

---

## 五、高频伴随 Artifact 扁平化与 `PagedSlots` 补齐

### 5.1 `PagedSlots` / `DenseIdOverlayMap` 补齐
- `crates/rspack_core/src/module_graph/rollback/paged_slots.rs`：新增 `with_flat_capacity(cap: usize)`（仅 `Vec::with_capacity`，保持 `len == 0` 防误触发 `demote_flat`）、`live_len()`、`iter_mut()`、`par_iter()`、`par_iter_mut()`。
- `crates/rspack_core/src/module_graph/rollback/dense_id_overlay_map.rs`：将键约束从 `Deref<Target = u32>` 升级为极简 `DenseIndex { fn slot_index(&self) -> usize; }`（兼容 `DependencyId` / `ModuleGraphConnectionId` / `ExportsInfo` 与带高 12 位标签的 `ModuleIdx`，防止误用裸 `u32` 下标），并新增 `with_flat_capacity(cap: usize)`、`len()`、`iter()`、`has_checkpoint()`、`par_iter_mut()`（若已 `checkpoint()`，先将未物化的 `base` 存活项物化进 `overlay` 后并行可变迭代，满足 `ExportsInfoArtifact::reset_all_exports_info_used()`）。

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
