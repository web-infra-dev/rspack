# Rspack ModuleGraph 扁平化与全阶段并发改造总执行方案

> 本文档为系列改造方案的**总入口、分步实施计划（Step 1–5）与 Benchmark 评测规范**。各子系统的详细架构与数据结构设计已拆分为 7 份独立文档，便于独立评审与演进：
>
> 0. **三项前置可独立合入 `main` 的 `NormalModule` 瘦身优化（`424 B → 128 B`，整 2 条 Cache Line，单段 32 KB）**：
>    - **`ResolvedModuleEffect` 规则级去重合并（`-96 B`）**：[normal-module-slim-plan.md](./normal-module-slim-plan.md) — 将 104 B 的只读 `module_type` + `effect_indices` + `loaders` + `loader_metadata` + `extract_source_map` 5 合 1 为规则级去重的 8 B `Arc<ResolvedModuleEffect>`（内部保留 `effect_indices` 兼容 PR #17059 portable cache），消除每模块 3 次 `FxDashMap` 选项查表、`run_loaders` 每次构建的 2 次堆克隆及重复 `resolve_loader` 解析。
>    - **`[AtomicU32; 2]` 双槽体积缓存 + `OnceBox<NormalModuleExtra>` 扩展冷槽 + 彻底移除 `SourceSizeCache`（`NormalModule` `-160 B`、`ConcatenatedModule` `-120 B`）**：[normal-module-once-box-plan.md](./normal-module-once-box-plan.md) — 将 `NormalModule` 的 `cached_source_sizes`（128 B）+ `asset_filename_override`（40 B）+ 废弃 `debug_id`（8 B）收敛为 `cached_source_sizes: [AtomicU32; 2]` + `extra: OnceBox<NormalModuleExtra>`（共 16 B），同时将唯一另一处使用 `SourceSizeCache` 的 `ConcatenatedModule` 改为构造期预算 `cached_size: f64`（8 B），整文件删除 `source_size_cache.rs`。
>    - **8 B 字符串瘦指针化（`-40 B`）**：`pub type ModuleLayer = Atom;`（`Option<Atom>` `24 B → 8 B`）+ `raw_request: Atom`（`16 B → 8 B` 去重）+ `request / user_request: Option<ThinStr>`（基于现成 `triomphe::ThinArc<(), u8>`，`16 B → 8 B` 非驻留随模块释放），使 `Option<NormalModule>` 严丝合缝卡进 **`128 B`（2 条 Cache Line，单段 `32 KB`）**。
> 1. **核心数据结构与内存布局**：[module-graph-data-structures.md](./module-graph-data-structures.md)
>    - 位打包 `ModuleIdx(NonZeroU32)`（高 12 位：`is_seal` 1b + `module_kind` 2b + `has_layer` 1b + `hot_type` 3b + `reserved` 5b 紧邻 `seg_id`，白嫖 `Option<ModuleIdx> == 4 B`；低 20 位：`seg_id` 12b + `offset` 8b）、`StealCell` 分段 `SegmentVec<T>`（冻结态 0 `unsafe`）、**去 `enum` 三纯表 `SegmentModuleStore`**（`metas: SegmentVec<ModuleMeta>` `16 B/槽` `4 KB/段` + `normal_modules: SegmentVec<NormalModule>` `128 B/槽` `32 KB/段` + 稀疏 `other_modules: SegmentVec<ModuleRef>` `8 B/槽` `2 KB/段`）、`Arc<MakeArena>`（直接持 `RawSegment<NormalModule>`）+ Tokio OS 线程 `TlsCursor` + `OwnedNormalSlot`（0 `Box`/0 `Arc`/无 `enum`）、双态 N-API 安全 Guard、冻结态双向 CSR 与高频伴随 Artifact 扁平化。
> 2. **Make 阶段并发架构**：[make-parallel-architecture.md](./make-parallel-architecture.md)
>    - 彻底删除 `TaskLoop` 调度器、`module_factory` 统一 `tokio::spawn` 入队借 work-steal 在目标 OS 线程完成分配、按 Tokio OS 线程数的 TLS 游标 + `MakeArena` + `OwnedNormalSlot` 跨线程直读直写、`papaya::HashMap` + `FxBuildHasher` 无锁 `id_to_idx` + 前置 `create_id` 去重 + 双层限流、解耦 `ModuleExecutor`（`RepairObserver`）与 Watch `cutout` 闭环。
> 3. **Seal 阶段并发架构（兼容 Webpack）**：[seal-parallel-architecture.md](./seal-parallel-architecture.md)
>    - 4 大阶段 20 个 Pass 串行墙剖析、按 `Segment(256)` 原地无锁并行写、图算法内部并发、跨 Pass DAG 并发与 Per-Segment 融合、确定性与 JS Hook 边界。
> 4. **去 Webpack 硬隔离的流式流水线架构**：[streaming-pipeline-architecture.md](./streaming-pipeline-architecture.md)
>    - 数学不可消除的 2 个闭世界同步核、Wave 1（Make ∥ 自底向上分析 ∥ `.o` 重定位预生成）→ Sync Core → Wave 2（Per-Chunk 流式 Link/Minify/ContentHash/写盘即释放）与 Dev 全流式模式。
> 5. **拆除硬屏障的公开 API 裁撤清单与流式替代模型**：[streaming-pipeline-api-removals.md](./streaming-pipeline-api-removals.md)
>    - 按 3 道硬屏障逐项列出的必须删除 Hook 与非 Hook API/配置语义（含源码落点），以及 `resolveId`/`transform`/`renderChunk`/`finalizeBundle(BuildManifest)` 流式插件替代模型。
> 6. **独立替代/终态方案（`build_results` 独立拆表 + 静态 `struct Module` + `enum ModuleKind`）及双方案内存布局对比**：[module-static-enum-build-result-table-plan.md](./module-static-enum-build-result-table-plan.md)
>    - 评估将 `Arc<ModuleBuildResult>` 拆为独立 `SegmentVec`（`8 B/槽`，`2 KB/段`）、模块本体收敛为静态公共头 `#[repr(align(64))] struct Module` + `enum ModuleKind`（`128 B/槽`）的完整设计，并与现行主方案做逐字节与 Cache Line 局部性对比。
>    - **对应大重构 PoC 分步执行与双基准（`~/projects/rspack-ecosystem-benchmark` + 仓内 CI Benchmark）评测方案**：[module-static-enum-poc-plan.md](./module-static-enum-poc-plan.md)（按「数据结构独立提交 → Make 并发改造 + Bench → Seal 并行改造 + Bench」三阶段推进）。

---

## 一、总体目标与阶段划分

| 里程碑 | 核心目标 | 架构参考 |
| --- | --- | --- |
| **PoC Phase A（Step 1–4）** | 落地 `StealCell` 分段 `SegmentVec`（冻结态 0 `unsafe`，`mimalloc` 按需建段）、缓存容量 hint、`make` 末投影 `ModuleMeta` 热表、冻结态双向 CSR、伴随 Artifact 扁平化，4 个热点 Seal Pass 切入 `ModuleIdx` + `ModuleMeta` + CSR（100% 兼容外部插件） | [module-graph-data-structures.md](./module-graph-data-structures.md) |
| **PoC Phase B（Step 5）** | 落地 **`Arc<MakeArena>`**（直接持 `RawSegment<NormalModule>`）+ Tokio OS 线程 `TlsCursor` + **`OwnedNormalSlot`** 收紧 `NormalModule` 热路径（`128 B/槽` `32 KB/段`，0 `Box`/0 `Arc`/无 `enum`；14 个非 `NormalModule` 类型 0 改动走稀疏 `other_modules: SegmentVec<ModuleRef>` `2 KB/段`），落地双态 N-API `ModuleBindingGuard::{Owned, ReadOnly}` 消除全仓 10 处裸指针 | [module-graph-data-structures.md](./module-graph-data-structures.md) |
| **Make 并发化（Post-PoC）** | 删除 `TaskLoop` 调度器与 `module_executor/overwrite.rs`，切入无装箱直线并发 `async` 流水线（`module_factory` `tokio::spawn` 入队支持 work-steal）+ `papaya::HashMap`（`FxBuildHasher`）并发 `id_to_idx` + `make` 末 `Arc::try_unwrap` 冻结与并行投影 `ModuleMeta` | [make-parallel-architecture.md](./make-parallel-architecture.md) |
| **Seal 并发化（Post-PoC）** | 扁平化 per-module Seal Artifact 落地按段原地并行写、图算法并行 BFS / 三步并发 Scope Hoisting、跨 Pass DAG 与 Per-Segment 流水融合 | [seal-parallel-architecture.md](./seal-parallel-architecture.md) |

### 非目标与开发约束
- **PoC 阶段（Step 1–5）** 暂不在同一批次内删除 `make` 阶段 `TaskLoop` 调度器，以便独立归因图扁平化、CSR、SoA 与 `MakeArena` + `OwnedNormalSlot` 模型的收益；但底层原语均原生按并发无锁设计，完成 Step 5 后即可零返工进入 Make / Seal 并发化；
- **Phase A** 不破坏对外 `&ModuleIdentifier` 公开方法签名及 `rspack_binding_api` 行为；不将 `ModuleIdx` 写入持久化缓存文件；
- **Allocative 约束**：定长数组类型必须使用整数字面量（`[StealCell<Box<Segment<T>>>; 4096]`、`[OnceLock<Box<RawSegment<T>>>; 4096]`、`[Option<T>; 256]`、`[Option<V>; 1024]` 等）；冻结态 `Segment<T>` 与 `SegmentVec<T>` 无裸指针/未初始化内存/`UnsafeCell`，可直接 `#[derive(Allocative)]`；
- **测试规范**（见 `AGENTS.md`）：不在普通源码改动中新增散落的 crate 内联 `#[test]`，优先复用现有 Rust 测试套件与 `tests/rspack-test/`；修改 Rust 后运行 JS 测试前须先 `pnpm run build:binding:dev`（或 `build:cli:dev`），运行性能基准前须先 `pnpm run build:cli:release`。

---

## 二、PoC 4 个热点 Seal Pass 切入范围（Step 4）

1. **`FlagDependencyExportsPlugin`**（`crates/rspack_plugin_javascript/src/plugin/flag_dependency_exports_plugin.rs`）：
   - `visited` / 队列改用 `ModuleBitSet` + `VecDeque<ModuleIdx>`；
   - 出边遍历直调 `get_outgoing_connections_by_idx`，通过 `conn.module_idx` 跳转；
   - 模块属性读 `module_meta_by_idx`（零 vtable），`ExportsInfo` 走 `*_by_idx`，第 704 行改用 `alloc_exports_info()`。
2. **`FlagDependencyUsagePlugin`**（`crates/rspack_plugin_javascript/src/plugin/flag_dependency_usage_plugin.rs`）：
   - BFS 队列与去重表改用 `ModuleIdx` + `ModuleBitSet` / 按 `idx.slot_index()` 索引的 `Vec`；
   - 出边、`ModuleMeta`、`ExportsInfo` 读写全走 `*_by_idx`。
3. **`BuildChunkGraph` / `CodeSplitter`**（`crates/rspack_core/src/compilation/build_chunk_graph/code_splitter.rs`、`crates/rspack_core/src/compilation/build_chunk_graph/mod.rs`）：
   - `assign_depths` 与模块顺序遍历（`pre_order_index` / `post_order_index` / `depth`）的内层 `visited` 与出边遍历改用 `ModuleIdx` + `ModuleBitSet` + CSR 切片。
4. **`ModuleConcatenationPlugin`**（`crates/rspack_plugin_javascript/src/plugin/module_concatenation_plugin.rs`）：
   - 入边/出边遍历改走 `get_incoming_connections_by_idx` / `get_outgoing_connections_by_idx`；
   - 候选检查、bailout、`ModuleMeta`（`build_meta` / `module_type` / `kind`）、`AsyncModules` / `ExportsInfo` 查询全走 `*_by_idx`。

---

## 三、分步实施顺序与阶段门禁（Step 1–5）

建议按以下 5 步分批提交，每步保持全量可编译、可验证：

### Step 1：`StealCell` 分段 `SegmentVec` 基础设施与缓存容量提示
1. 扩展 `crates/rspack_core/src/utils/steal_cell.rs`（`StealCell::empty()`、`StealCell::restore()`），新增 `crates/rspack_core/src/module_graph/segment_vec.rs`（`SegmentAllocator`（`empty_segs: Mutex<Vec<u32>>` + `empty_seg_count: AtomicU32` + `seg_live: Box<[u16; 4096]>` / `partial_segs: Vec<u32>`）、`#[repr(transparent)] Segment<T>`（纯粹 `[Option<T>; 256]` 严守整页）、`#[repr(transparent)] RawSegment<T>`（纯粹 `[UnsafeCell<Option<T>>; 256]`）、单字段 `SegmentVec<T>`（`Box<[StealCell<Box<Segment<T>>>; 4096]>`，按需由 `mimalloc` 并发分配，无 `prealloc_pool`）、`SegmentOverlayTable<V>`、`ModuleBitSet`）。
2. 新增 `crates/rspack_core/src/module_graph/module_index.rs`（`ModuleIdx(NonZeroU32)` 高 12 位标签打包 + `slot_index()`、`ModuleIndexTable`（`id_to_idx` 采用 `papaya::HashMap<ModuleIdentifier, ModuleIdx, rustc_hash::FxBuildHasher>`）、`SharedModuleIndexTable`）。
3. 扩展 `PagedSlots` 与 `DenseIdOverlayMap` 缺失方法（键约束升级为 `DenseIndex { fn slot_index(&self) -> usize; }` 兼容带高 12 位标签的 `ModuleIdx`，补 `with_flat_capacity`、`live_len`、`iter`、`par_iter_mut` 等）。
4. 接入主 `Compilation` 与 `ModuleExecutor` 各自的独立 `SharedModuleIndexTable`（确保 `IncrementalArtifacts::recover` 跨 rebuild 一致）。
5. 扩展 `crates/rspack_core/src/compiler/mod.rs` 的 `Meta`，记录并读取（clamp）`last_module_count`、`last_connection_count`，用于预留 `id_to_idx` 与 `PagedSlots` 容量（避免连续结构 `rehash`/`realloc`）。
- **验证**：`cargo check --workspace && pnpm run test:rs`。

### Step 2：`SegmentVec` 节点表 + 精确 `16 B` 热 `ModuleMeta`（Phase A）
1. 将 `RstestPlugin::optimize_dependencies`（`crates/rspack_plugin_rstest/src/plugin.rs:187`）对 `factory_meta` 的 Seal 期越界写迁入 `SideEffectsStateArtifact`，使 `factory_meta` 在 `make` 结束后 100% 静态不可变；实现 `SegmentModuleStore`（Phase A：`metas: SegmentVec<ModuleMeta>` + `modules: SegmentVec<ModuleRef>`，其中 `16 B` `ModuleMeta` 剔除已被 `ModuleIdx` 折叠的 `kind`/`layer`/`module_type`，仅含 `identifier` 8 B + `PackedBuildMeta(u32)` 4 B + `BuildInfoFlags(u16)` 2 B + `Option<FactoryMeta>` 1 B + `source_types_bits: u8` 1 B，单段 `4 KB`）。
2. 将 `ModuleGraphData::{modules, module_graph_modules}` 迁移到 `SegmentModuleStore` / `SegmentOverlayTable<ModuleGraphModule>`。
3. 为 `ModuleGraphConnection` 增加 `module_idx`、`original_module_idx`，同步更新 [module-graph-data-structures.md](./module-graph-data-structures.md#43-csr-冻结时机与全量图修改入口避坑清单) 列出的全部图写入/重定向/撤销方法（含 `cutout` 槽位回收与空段释放、Seal `reset()` 整段释放 `>= make_end_seg`）。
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
1. 按第二节依次改造 `FlagDependencyExportsPlugin`、`FlagDependencyUsagePlugin`、`BuildChunkGraph / CodeSplitter`、`ModuleConcatenationPlugin`。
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

### Step 5（Phase B）：`MakeArena` + Tokio OS 线程 TLS 游标 + `OwnedNormalSlot` + 去 `enum` 三纯表 + N-API 去裸指针
1. 落地 **`Arc<MakeArena>`**（`Box<[OnceLock<Box<RawSegment<NormalModule>>>; 4096]>` + `reserved_seg_ids` 启动逻辑槽位预留（0 字节内存预分配，消除冷启动单 atomic 争用）+ `next_idx: AtomicUsize` + `session_id: u64`，定址永不搬迁、自动 `Drop`、100% 通过 Miri）与 Tokio OS 线程 `TlsCursor`（含一次性稳定 `thread_slot` + `Weak<MakeArena>` + `session_id`，零常驻线程泄漏、多 `Compiler`/`ModuleExecutor` 严格隔离）；`SegmentModuleStore` 升级为 `Arc<RwLock<SegmentModuleStore>>`，底层采用去 `enum` 三纯表：`metas: SegmentVec<ModuleMeta>`（`16 B/槽`，`4 KB/段`）+ `normal_modules: SegmentVec<NormalModule>`（`128 B/槽`，`32 KB/段`，`build_result` 完整留存作为 `ModuleBuildCache` SSOT）+ 稀疏 `other_modules: SegmentVec<ModuleRef>`（`8 B/槽`，`2 KB/段`，14 个非 `NormalModule` 类型与 `trait Module::build(self: Box<Self>)` **0 行改动**，Seal `ConcatenatedModule` 段仅占 2 KB）。
2. 通过 `NormalModule::new_boxed(id, data)` 收口 5 个内置模块类型插件的 `create_module_class`（PR #18255）直接分配在 `MakeArena` 上：`BoxModule` 收缩为极简 2 变体 `{ Normal(OwnedNormalSlot), Other(Box<dyn Module>) }`（`Deref<Target = dyn Module>`），`RunnerContext::module` 直接改为 `OwnedNormalSlot`（彻底删除 `Box<NormalModule>`，免改 `rspack_loader_runner` 与 `js_loader/context.rs`）；前置 `create_identifier()` 去重避免 80–90% 重复依赖边构造（少数替换/`Deferred` 丢弃走 `Drop` + 同线程 LIFO 尾槽回退）；`Normal(slot).finish()` 原地 `slot.commit()` 消灭 `Arc::from(Box)` 二次堆分配；`make` 结束单次 `Arc::try_unwrap(arena)` 一次性收回所有满段与 Tokio OS 线程未满尾段插回 `normal_modules.spine`，并按新增段单遍并行投影生成精确 `16 B` `ModuleMeta`；下游按 `idx.is_normal()` 零访存分流直读 `&NormalModule` 或返回寄存器借用 `ModuleBorrowed<'a>`。
3. 落地双态 N-API 安全 Guard（`ModuleBindingGuard::{Owned, ReadOnly}`）：构建期 4 处 JS 回调（`buildModule` / JS Loader / Parallel Worker / `succeedModule`）使用 `Owned` 作用域守卫原地零拷贝指向构建中模块（出回调 RAII 置空，并带 `fallback: ReadOnlyModuleGuard` 兼容插件缓存至 Seal）；冻结后全部只读场景统一使用 `ModuleGraph` 提供的 `ReadOnlyModuleGuard`（经 `StealCell::try_read()` 100% Safe Rust 直读，0 裸指针，配合 `seg_generation` + `identifier` 防 UAF/ABA），彻底删除 `crates/rspack_binding_api/src/module.rs` 中的 `ModulePointer` 及全仓 10 处散落裸指针；同步适配 `ModuleGraph` 调用方与 `rspack_stats`。
4. 为 `MakeArena` + `TlsCursor` + `OwnedNormalSlot` 补充 Miri 验证（验证跨线程 `.await` / 取消 drop / LIFO 尾槽回退 / 异常 unwind / `Arc::try_unwrap` 冻结路径零 UB），并重复 Step 4 全量测试与第四节 Benchmark（Gate 2），量化去除 95%+ `NormalModule` 的 `Box`/`Arc` 堆分配与虚调用后的额外 RSS 与 CPU 净收益。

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
- **安全与确定性**：Phase B 后 `rspack_binding_api` 彻底删除散落的 `ModulePointer` 裸指针，收敛为双态安全封装 `ModuleBindingGuard::{Owned, ReadOnly}`；Rust 构建期全程通过 Worker 独占 `Box<Segment>` 拿 `&mut`（零 `SlotState`、零槽级 `UnsafeCell`）；全量 Rust / JS 测试通过，同配置重复冷构建产物字节级一致。
