# Rspack Seal 阶段并发架构设计

> 本文档是 Rspack 扁平化与全阶段并发改造系列架构文档之一，梳理 **兼容 Webpack 生命周期前提下，Seal 阶段 20 个 Pass 的真实读写依赖、现状串行墙，以及基于冻结 `SegmentModuleStore` + `ModuleIdx` + `FrozenAdjacencyCsr` 的 4 层并发改造架构**。
>
> 配套文档：
> - 核心数据结构与内存布局：[module-graph-data-structures.md](./module-graph-data-structures.md)
> - Make 阶段并发架构：[make-parallel-architecture.md](./make-parallel-architecture.md)
> - 去 Webpack 硬隔离的流式流水线架构：[streaming-pipeline-architecture.md](./streaming-pipeline-architecture.md)
> - 公开 API 裁撤清单与流式替代模型：[streaming-pipeline-api-removals.md](./streaming-pipeline-api-removals.md)
> - 总执行方案与 Benchmark：[module-graph-flat-plan.md](./module-graph-flat-plan.md)

---

## 一、Seal 阶段全景与现状串行墙

依据 `crates/rspack_core/src/compilation/run_passes.rs:46-70`，`BuildModuleGraphPhasePass`（`make`）结束后，**`ModuleGraph` 的节点与基础依赖关系已经冻结**，后续 20 个 Pass 可归纳为 4 大阶段：

| 阶段 | 核心 Pass（源码执行顺序） | 做什么 | 主要读写对象 | 现状并发度与串行墙 |
| --- | --- | --- | --- | --- |
| **1. 模块图分析与依赖优化** | `FinishModules`（`FlagDependencyExports` / `InferAsyncModules` / `SideEffectsFlag` / 依赖诊断）→ `Seal` hook → `OptimizeDependencies`（`SideEffectsFlag` 跳边 / `FlagDependencyUsage` / `InlineExports`） | 推导模块提供的 exports、异步/TLA 传染、无副作用识别与跳过 barrel 边、从入口追踪 used exports、常量导出内联 | **只读**冻结 `ModuleGraph`；**写** `ExportsInfoArtifact`、`AsyncModulesArtifact`、`SideEffectsStateArtifact`；仅 `SideEffectsFlag` 改少量边（overlay） | **BSP 半并行**：Rayon 并行读，但每轮必须 **`.clone()` 或 `mem::take` 再单线程写回 `HashMap`**；`deferred_pure_checks` 全串行 |
| **2. Chunk 图构建与合并** | `BuildChunkGraph`（`CodeSplitter` + `assign_depths`）→ `OptimizeModules`（循环依赖等）→ `OptimizeChunks`（`SplitChunks` / 合并去重 / 删空 Chunk）→ `OptimizeTree` → `OptimizeChunkModules`（`ModuleConcatenation` Scope Hoisting + `ImportedByDefer`） | 按异步边界切分 ChunkGroup/Chunk、计算 `depth`/`pre_order_index`、拆公共包、将满足条件的 ESM 合并为 `ConcatenatedModule` | **读** `ModuleGraph` + `ExportsInfo` + `AsyncModules`；**写** `ChunkGraph` / `ChunkByUkey`；`ModuleConcatenation` 在 Seal 段追加新模块并批量改边 | **`BuildChunkGraph` 主循环串行**（仅 `prepare` 与部分合并并行）；**`ModuleConcatenation` 找组串行、造模块并行、写回串行** |
| **3. ID、Hash、Codegen 与 Runtime** | `ModuleIds` → `ChunkIds` → `AssignRuntimeIds` → `OptimizeCodeGeneration` → `CreateModuleHashes` → `CodeGeneration` → `RuntimeRequirements` → `CreateHash`（Chunk Hash + RuntimeModule Codegen） | 分配模块/Chunk ID、算模块 runtime hash、生成模块目标代码、收集模块→Chunk→Entry 三级 `RuntimeGlobals` 与 RuntimeModule、算 ChunkHash / ContentHash / FullHash | **只读** `ModuleGraph` + `ChunkGraph` + `ExportsInfo`；**写** `ModuleIds`、`CgmHash`、`CodeGenerationResults`、`Cgm/CgcRuntimeRequirements`、`ChunkHashes` | **计算高度并行，写回全串行**（全靠 `rspack_parallel::scope` 算完 `collect Vec` 再单线程循环灌 `IdentifierMap`）；`runtime_requirements.chunks/entries` 串行 |
| **4. 产物渲染与后处理** | `CreateModuleAssets` → `CreateChunkAssets` → `ProcessAssets`（Minify / SourceMap / 用户插件）→ `AfterProcessAssets` → `AfterSeal` | 汇总模块 emit 资源、把 `CodeGenerationResults` 拼装成 JS/CSS 文件、压缩与资源后处理 | **只读**全图；**写** `CompilationAssets` | `CreateChunkAssets` 按 Chunk 并行渲染，`emit_asset` 串行；`ProcessAssets` 视插件而定 |

### 现状最普遍的串行写回热点（源码落点）
- `crates/rspack_plugin_javascript/src/plugin/flag_dependency_exports_plugin.rs:108-145`：每轮并行时被迫 `.clone()` 整个 `ExportsInfoData`，算完再单线程插回 `HashMap`；
- `crates/rspack_plugin_javascript/src/plugin/flag_dependency_usage_plugin.rs:193-241`：先单线程 `std::mem::take` 从 `HashMap` 掏出，并行算完再单线程塞回；
- `crates/rspack_plugin_javascript/src/plugin/side_effects_flag_plugin.rs:271,365-373`：`deferred_pure_checks` 全串行，`optimize_dependencies` 算完 `Vec` 再单线程建两个 `IdentifierMap`；
- `crates/rspack_core/src/compilation/create_module_hashes/mod.rs:107-147`、`code_generation/mod.rs:265-289`、`runtime_requirements/mod.rs:235-238`：全部是并行收集大 `Vec` 后单线程循环插 `IdentifierMap`。

---

## 二、核心并发前提：Make 与 Seal 共享的 `Segment(256)` 物理页范式

`make` 阶段结束并无条件调用 `freeze_adjacency()` 后，底层具备 3 个天然利好并发的基础属性：
1. **基图全段冻结只读**：`SegmentModuleStore`（`metas` + `normal_modules` + 稀疏 `other_modules`）与 `FrozenAdjacencyCsr` 在整个 Seal 期零锁并发 `&T` 共享，零原子零 `unsafe`；
2. **统一稠密坐标 `ModuleIdx(0..N)`**：无需任何字符串哈希或分片换算，直接作为所有 per-module Artifact 数组下标；
3. **跨表物理页对齐的 `Segment(256)` 粒度**：1 个 Segment = 256 个模块（`ModuleMeta` 恰好 `4 KB` = x86 1 页，`NormalModule` 恰好 `32 KB` = Apple Silicon 2 页 / x86 8 页），天然成为 Rayon 并行切分与结果原地写入的基本工作单元——**零伪共享、零 `rehash`、零单线程 `HashMap` 归并**。

> **架构对称性**：
> - **`make` 阶段**：`Arc<MakeArena>` 统一持有定址 `RawSegment<NormalModule>` + Tokio OS 线程 TLS 轻量游标将 95%+ `NormalModule` 原地构造成 `OwnedNormalSlot`（外部工厂照旧走 `Arc<dyn Module>` 按需存稀疏 `other_modules`） → `make` 末单次 `Arc::try_unwrap` 冻结归还 `StealCell<Box<Segment>>` 并单遍并行投影 `16 B` 热表 `ModuleMeta`；
> - **`seal` 阶段**：基图冻结只读 `&` + 各类 per-module 产出 Artifact 按同一 `Segment(256)` 切片并发 `&mut` 原地写。

---

## 三、4 层 Seal 并发改造架构

### 第 1 层（最直接、收益最大）：按 `Segment(256)` 原地无锁并行写，消灭所有「算 `Vec` → 串行灌 `HashMap`」

1. **Per-Module Seal Artifact 全部对齐 `ModuleIdx`**：
   - 将 `ChunkGraphModule`、`ModuleIds`、`CgmHash`、`CodeGenerationResults`、`CgmRuntimeRequirements`、`SideEffectsState`、`DependenciesDiagnostics` 等高频按模块索引的表改造为按 `ModuleIdx` 索引的扁平数组或 `SegmentVec`（与 [module-graph-data-structures.md](./module-graph-data-structures.md) 共享同一坐标空间）；
2. **全量并行 Pass 走 `par_chunks_mut(256)`（100% Safe Rust）**：
   - `CreateModuleHashes`、`CodeGeneration`、`process_modules_runtime_requirements`、`SideEffectsFlag::optimize_dependencies`（状态计算）：每个 Rayon 任务读取连续 `4 KB` 的 `ModuleMeta` 段 + 写入自己独占的 `&mut [Option<V>; 256]` 结果段；
   - **彻底消除**：中间结果 `Vec` 分配、单线程循环 `HashMap::insert`、`rehash` 抖动、跨核伪共享。
3. **稀疏子集迭代 Pass 按 `seg_id` 分桶原地写**：
   - `FlagDependencyExportsPlugin` 与 `FlagDependencyUsagePlugin` 每轮只处理活跃 `batch`（可能远小于全图）：
   - 按 `idx.seg_id()` 对本轮 `batch` 分桶，利用 `SegmentVec::par_visit_segments_mut` 让每个 Rayon 任务独占该段的 `&mut Segment<ExportsInfoData>` **原地修改**；
   - **彻底干掉** `ExportsInfoData::clone()`（`flag_dependency_exports_plugin.rs:111`）和 `std::mem::take` 来回搬运（`flag_dependency_usage_plugin.rs:201`）；
   - 反向依赖图与变更标记改为 `Vec<SmallVec<[ModuleIdx; 4]>>` + `AtomicModuleBitSet`（`AtomicU64::fetch_or`），消除每轮单线程重建 `IdentifierMap<IdentifierSet>`。

---

### 第 2 层：攻克图算法内部的串行热点（借助冻结 `CSR` + `ModuleBitSet` + Seal 独占段）

#### 2.1 `FinishModules` 内部图遍历并发化
- **`SideEffectsFlagPlugin::finish_modules`**（`side_effects_flag_plugin.rs:271`）：
  - 当前全串行扫 `module_graph.modules()` 做 `deferred_pure_checks`；改造为按 `Segment(256)` `par_chunks_mut` 并发计算并原地写 `SideEffectsState` 段。
- **`InferAsyncModulesPlugin`**（`infer_async_modules_plugin.rs:42-50`）：
  - 初始种子直接扫描连续 `4 KB` `ModuleMeta::build_meta.has_top_level_await()` 段（无需解引用 `Arc<dyn Module>` 与 `build_meta()` 虚调用）；
  - 沿 `FrozenAdjacencyCsr` 入边做**层次同步并行 BFS**（每层按当前 frontier 并行查入边、通过 `AtomicModuleBitSet` 无锁去重生成下一层 frontier），确定性 100% 等价。

#### 2.2 `BuildChunkGraph`（`CodeSplitter`）并发化
- **`prepare()` 扁平并行**（`code_splitter.rs:2885`）：按 `ModuleIdx` `par_iter_mut()` 直接填入 `Vec<Option<PreparedBlockConnectionMap>>`，消除收集回 `IdentifierMap` 的开销；
- **`available_modules` 零映射直连**：位图直接用 `ModuleIdx` 做 bit 下标，删掉 `CodeSplitter` 自己额外维护的 `HashMap<ModuleIdentifier, usize>` 双向映射；
- **`assign_depths` 层次同步并行 BFS**：基于 `FrozenAdjacencyCsr` + `Vec<AtomicU32>` 并行按层松弛最小深度（深度结果与同层访问顺序完全无关，100% 确定性）；
- **多 Entry / 互不相交异步子图并发展开**：不同 Entry 或无交集的异步块并发展开 `ProcessBlock`，只在合流 `ChunkGroup` 处归并（复用现有 `process_chunk_groups_for_merging`）；`pre_order_index` 保留极薄一遍 `CSR` DFS（2 万模块 < 1 ms，保证 100% 确定性顺序）。

#### 2.3 `ModuleConcatenationPlugin`（Scope Hoisting）三步并发化
当前 `module_concatenation_plugin.rs` 仅在造 `ConcatenatedModule` 时并行（第 1632 行），找组与写回全串行；基于新数据结构可拆为 3 步并发：
1. **Step A（静态资格并行预筛）**：按段并行扫描 `ModuleMeta` + `CSR`，预先填好 `Vec<ConcatEligibility>`（是否 ESM、有无 eval/bailout、是否 async、是否单 runtime、外部入边初筛）；
2. **Step B（候选组并行探索 + 确定性选组）**：按互不重叠的 Chunk / 连通分量并行探索候选 `ConcatConfiguration`（读冻结 `CSR` + 原子失败缓存 Bitset），再统一按确定性规则（组大小 + root `ModuleIdentifier`）贪心选组；
3. **Step C（独占 Seal 段并行落盘）**：创建 `ConcatenatedModule` 时，各 Worker 各自从 `seg_id >= make_end_seg` 领取独占 Seal 段并行写入，完成后整段挂入 `SegmentModuleStore`，下次 `reset()` 依旧整段丢弃、零 `undo_stack`。

---

### 第 3 层：跨 Pass DAG 并发与后半段 Per-Segment 流水融合

核对各 Pass 的真实读写集合后，因为 `ModuleGraph` 只读且产出表彼此正交，可安全打破多处人为串行屏障：

#### 3.1 无写冲突的 Pass 级 DAG 并发
```text
                         ┌──▶ InferAsyncModules ─────────────────────────┐
Freeze ModuleGraph ──────┤                                               ├──▶ Seal Hook
                         └──▶ FlagDependencyExports ─▶ SideEffectsFlag ──┘
                                                       (finish_modules)
```
1. **`FinishModules` 内部并行**：源码确认 `InferAsyncModulesPlugin`（`infer_async_modules_plugin.rs:15-21`）完全不读 `ExportsInfoArtifact` 与 `SideEffectsStateArtifact`，三者只读冻结 `ModuleGraph`、写三张独立表，可安全执行 **`InferAsyncModules` ∥ (`FlagDependencyExports` → `SideEffectsFlag::finish_modules`)**；
2. **`CreateModuleAssetsPass` 解耦提前并行**：`create_module_assets/mod.rs:21` 仅读 `module.build_info().assets` + `ChunkGraph`，完全不依赖 `CodeGeneration`、`RuntimeRequirements` 或 `CreateHash`，只要 `OptimizeChunkModules` 确定最终 Chunk 归属后即可与其他 Pass 并行（或与 `CreateChunkAssets` 并行）；
3. **`OptimizeModules` 与 `OptimizeChunks` 读图阶段解耦并行**：如循环依赖检测等纯只读模块图检查无需阻塞 `SplitChunks` 的前置准备。

#### 3.2 后半段 Per-Segment Cache-Hot 融合（`CodeGeneration` + `process_modules_runtime_requirements`）
- 观察 `runtime_requirements/mod.rs:190`：在 99% 无 `code_generation_dependencies` 且未注册 `after_code_generation` hook 的模块上，`process_modules_runtime_requirements` 只读**本模块自己**刚产出的 `CodeGenerationResult::runtime_requirements`；
- **融合执行**：按 `Segment(256)` 合并为单轮并行遍历——同一 Worker 刚算完本模块的 `CodeGenerationResult`，趁对象仍在 L1/L2 Cache 中立刻计算该模块的 `runtime_requirements`，并分别原地写入当前 `seg_id` 的两张结果段，省去一次全局同步栅栏与一次 2 万模块全图冷扫。

---

### 第 4 层：硬数据依赖、确定性红线与 JS Hook 降级边界

经源码审计，以下边界属于**真实强依赖或兼容性红线**，必须保留串行屏障或降级兜底：

1. **不可打穿的跨 Pass 强数据依赖**：
   - `FlagDependencyExports` → `SideEffectsFlag::finish_modules`（`side_effects_flag_plugin.rs:286` 读 `exports_info_artifact` 执行 `deferred_pure_check`）；
   - `SideEffectsFlag::optimize_dependencies` → `FlagDependencyUsage`（需先完成 barrel 跳边再追踪 used exports）；
   - `ModuleIds` → `ChunkIds`（`crates/rspack_ids/src/*chunk_ids*` 全部 5 个 ChunkId 插件均读取 `&compilation.module_ids_artifact` 生成稳定排序/哈希）；
   - `other_chunks` hash → 按拓扑序的 `runtime_chunks` hash → `FullHash` → `CreateChunkAssets`（`create_hash/mod.rs:150-350`）。
2. **确定性红线**：
   - 任何影响产物字节的顺序（`pre_order_index`、Module/Chunk ID、Chunk 内模块排序、FullHash 归约）仍严格按 `ModuleIdentifier` / AST 序 / `ChunkId` 归约，**绝不依赖并发完成时序或 `ModuleIdx`**。
3. **JS Hook 动态降级**：
   - 当检测到用户注册了会跨模块观察中间态的 JS Hook（如自定义 `afterCodeGeneration`、`optimizeChunks`、`concatenationScope`、`processAssets` 阶段钩子）时，相关融合或跨 Pass 并发自动退回屏障安全路径。

---

## 四、落地节奏衔接

1. **PoC Phase A（[module-graph-flat-plan.md](./module-graph-flat-plan.md) Step 3–4）**：先完成 `FrozenAdjacencyCsr`、`ExportsInfoArtifact` / `AsyncModulesArtifact` 扁平化，以及 4 个最热 Seal Pass 切入 `ModuleIdx` + `ModuleMeta` + CSR；
2. **Seal 并发 Phase 1（第 1 层）**：将 `ChunkGraphModule`、`ModuleIds`、`CgmHash`、`CodeGenerationResults`、`CgmRuntimeRequirements` 切入 `ModuleIdx` / `SegmentVec`，落地 `par_chunks_mut(256)` 与按 `seg_id` 分桶原地写；
3. **Seal 并发 Phase 2（第 2–3 层）**：落地 `InferAsyncModules` / `assign_depths` 并行 BFS、`ModuleConcatenation` 三步并发、`FinishModules` DAG 并行与 `CodeGen + ModuleRuntimeRequirements` Per-Segment 融合。

---

## 五、延伸：去 Webpack 硬隔离后的全流式流水线架构

关于放弃 Webpack 钩子兼容后如何进一步打通「Make ∥ 自底向上分析 ∥ `.o` 预代码生成」与「Per-Chunk 流式 Link → Minify → ContentHash → 写盘即释放」，详见 [streaming-pipeline-architecture.md](./streaming-pipeline-architecture.md)；对应需要删除的公开 Hook 与 API 清单详见 [streaming-pipeline-api-removals.md](./streaming-pipeline-api-removals.md)。
