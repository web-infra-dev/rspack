# 大重构 PoC 执行方案：静态 `struct Module` + `build_results` 独立表 → Make 并发 → Seal 并发

> 本文档是按 **[module-static-enum-build-result-table-plan.md](./module-static-enum-build-result-table-plan.md)（方案二：`16 B ModuleMeta` + `128 B #[repr(align(64))] struct Module / enum ModuleKind` + `8 B build_results` 独立表 + `ModuleView<'a>`）** 落地的**完整大重构 PoC 执行手册**。
>
> 核心执行节奏严格分为 **3 大独立提交阶段 + 2 道全量 Benchmark 对比关卡**（以改造前基线为锚点）：
> 1. **Stage 0（基线锁定）**：在改动前统一采集 `~/projects/rspack-ecosystem-benchmark` 与仓内 CI Benchmark（`walltime` + `benches` + 内存快照）的 `baseline`；
> 2. **Stage 1（数据结构彻底重构，独立提交）**：通过 `ModuleView<'a>` 中间兼容态分步平滑迁移全仓调用点，落地三张分段表（`metas` + `modules` + `build_results`）、双向 `FrozenAdjacencyCsr`、伴随 Artifact 扁平化、`MakeArena` 与 N-API `ModuleBindingGuard`，全量测试通过后**单独提交**；
> 3. **Stage 2（Make 阶段无锁直线并发改造，独立提交 + Bench Gate 1）**：彻底删除 `TaskLoop` 单写者调度器，切入 `tokio::spawn` work-stealing 直线流水线 + `papaya` 无锁去重 + `TlsCursor` 零原子占槽 + 分片 Staging 归并，**单独提交后跑全套 Bench 对比改造前 `baseline`**；
> 4. **Stage 3（Seal 阶段全链路并行化改造，独立提交 + Bench Gate 2）**：落地 Per-Segment 原地无锁并行写、并行图算法（BFS / 分桶 `ExportsInfo` / 三步并发 Scope Hoisting）与跨 Pass DAG / Cache-Hot 融合，**单独提交后跑全套 Bench 同时对比 Stage 2 与改造前 `baseline`**。

---

## 一、目标终态架构速览（Stage 1 完成后定格的底层布局）

```text
ModuleIdx(NonZeroU32):
  [31: is_seal(1b)] [30..29: module_kind(2b)] [28: has_layer(1b)] [27..25: hot_type(3b, 1..=7)]
  [24..20: reserved(5b)] [19..8: seg_id(12b, 0..4095)] [7..0: offset(8b, 0..255)]

SegmentModuleStore (三张 2 的幂次整页/整档分段表，共享同一 ModuleIdx 坐标空间):
  1. metas: SegmentVec<ModuleMeta>                 // 16 B/槽 (4 个/Cache Line, offset << 4), 单段  4 KB
  2. modules: SegmentVec<Module>                   // 128 B/槽 (#[repr(align(64))], offset << 7), 单段 32 KB
  3. build_results: SegmentVec<Arc<ModuleBuildResult>> // 8 B/槽 (8 个/Cache Line, offset << 3), 单段  2 KB (2 万模块仅 160 KB 常驻 L2)
```

- **编译期尺寸硬门禁**（在 `crates/rspack_core/src/module_graph/segment_vec.rs` 写入静态断言）：
  ```rust
  const _: () = {
    assert!(std::mem::size_of::<Option<ModuleIdx>>() == 4);
    assert!(std::mem::size_of::<Option<ModuleMeta>>() == 16);
    assert!(std::mem::size_of::<Option<Module>>() == 128);
    assert!(std::mem::align_of::<Module>() == 64);
    assert!(std::mem::size_of::<Option<Arc<ModuleBuildResult>>>() == 8);
    assert!(std::mem::size_of::<ModuleView<'static>>() == 16);
  };
  ```

### 1.2 PoC 专项工程准则：`unsafe` 快速绕过与结论强制登记

> **核心原则**：本 PoC 的第一目标是**以最短工程路径验证架构上限与真实 Benchmark 收益**。凡是**物理上无内存搬迁、无多线程同址非原子写（Data Race）**，仅仅因为 Rust 借用检查器、生命周期级联传染或 N-API 安全守卫封装需要耗费大量重构成本的问题，**PoC 阶段一律果断用局部 `unsafe` 绕过，绝不恋战做类型体操**，并在最终输出结论中逐项如实列出。

1. **优先允许直接用 `unsafe` 绕过的 4 类高摩擦点**：
   - **N-API 模块绑定层（免做 `ModuleBindingGuard` 全套状态机）**：依托段 `Box<RawSegment<Module>>` / `Box<Segment<Module>>` 一旦分配定址永不搬迁的性质，N-API 层在 PoC 期可直接沿用/扩展轻量裸指针（如 `(NonNull<Module>, Option<NonNull<ModuleBuildResult>>)`）桥接 JS 访问，无需花费大量工时重构 `rspack_binding_api` 的双态 RAII `ModuleBindingGuard`；
   - **`ModuleView<'a>` 跨 `async` Hook / 旧 Trait 的生命周期传染**：遇到 `async_trait`、复杂闭包或插件 Hook 因引入 `ModuleView<'a>` 触发 `'a` 生命周期大面积级联传染时，在已知 `SegmentModuleStore` 在当前编译阶段只读存活的作用域内，直接用局部 `unsafe { std::mem::transmute }` 擦除/桥接生命周期（与仓内现有 `rspack_parallel::scope` `token.used` 同级），避免无关 Hook 大面积改泛型；
   - **按互不重叠 `seg_id` / `ModuleIdx` 的 Rayon 原地并行写**：Stage 2 收尾回填、Stage 3 按段并行写 Artifact 或按 `seg_id` 分桶原地修改 `ExportsInfoData` 时，只要算法分桶已保证不同线程访问的段/槽位互不相交，直接用 `UnsafeCell` / `SyncPtr`（`unsafe impl Send + Sync`）原地写，不在 PoC 期花时间封装复杂的 Safe 借用分割器；
   - **`MakeArena` 与 `SegmentVec` 段移交与读取**：可直接用 `AtomicPtr<Segment<T>>` / `UnsafeCell` 配合 `unsafe { &*ptr }` 实现零开销无锁读与冻结移交，省去 `StealCell` 借用适配折腾。
2. **不可触碰的物理底线（确保 Bench 数据 100% 真实有效）**：
   - 严禁对未定址、仍可能 `Vec::realloc` 搬迁的内存持裸指针；严禁两个线程在无同步/未分桶下同时非原子写同一个 `ModuleIdx` 槽位（防止 Bench 崩溃或结果失真）。
3. **强制打标与结论归集规范**：
   - 代码中每一处 PoC 捷径必须统一加注释前缀：`// POC-UNSAFE(Uxx): <绕过的具体编译/架构问题> | <正式合入 main 时的安全收敛方案>`；
   - PoC 结束输出结论报告时，必须执行 `rg -n "POC-UNSAFE" crates/` 将全部绕过项汇总进**第八节《PoC `unsafe` 绕过问题与正式收敛清单》**。

---

## 二、Stage 0：改造前基线采集（未改一行代码前先锁死 `baseline`）

在当前分支起点（或干净 `main` 基线 commit）一次性跑完并归档 `baseline`（所有后续阶段严格复用同一台机器、同一套电源模式、清空后台高负载进程）：

### 0.1 准备两套 Benchmark 环境（仅首次执行一次）
```bash
# 1) 准备仓内 CI Benchmark fixtures (.bench/rspack-benchcases，含自动生成的 threejs-10x 与 css)
cd /Users/bytedance/.t3/worktrees/rspack/t3-b4e37a36-e22471b2b47db700
pnpm run bench:prepare

# 2) 克隆并安装外部端到端基准仓库到 ~/projects/rspack-ecosystem-benchmark
mkdir -p ~/projects
if [ ! -d ~/projects/rspack-ecosystem-benchmark ]; then
  git clone https://github.com/web-infra-dev/rspack-ecosystem-benchmark.git ~/projects/rspack-ecosystem-benchmark
fi
cd ~/projects/rspack-ecosystem-benchmark
pnpm install
```

### 0.2 采集改造前 `baseline` 数据并落盘归档
```bash
# ── A. 仓内 CI Benchmark 基线 ──────────────────────────────────────────
cd /Users/bytedance/.t3/worktrees/rspack/t3-b4e37a36-e22471b2b47db700

# A1. 多核真实墙钟大数据量基准 (--bench walltime: threejs-10x dev & prod-sourcemap, 最高 16 线程)
BENCH_MODE=walltime RSPACK_BENCHCASES_DIR=$PWD/.bench/rspack-benchcases \
  cargo bench -p rspack_benchmark --bench walltime -- --save-baseline baseline

# A2. 全阶段与图 API 微基准 (--bench benches: Criterion 墙钟基线)
BENCH_MODE=walltime RSPACK_BENCHCASES_DIR=$PWD/.bench/rspack-benchcases \
  cargo bench -p rspack_benchmark --bench benches -- \
  "build_module_graph|module_graph_api|persistent_cache_restore|flag_dependency_exports|flag_dependency_usage|build_chunk_graph|split_chunks|create_concatenate_module|concatenate_module_code_generation|create_module_ids|create_module_hashes|runtime_requirements|create_module_assets|bundle@threejs|bundle@basic-react|bundle@css" \
  --save-baseline baseline

# A3. (若本机已装 codspeed + valgrind / Linux 容器) 采集 CI Simulation 指令数基线
# pnpm run build:bench:main && pnpm run bench:rust:local | tee .bench/codspeed-0-baseline.txt

# A4. 图存储内存与 Watch 多轮 Rebuild 内存基线
mkdir -p .bench/results
cargo run --profile release-debug -p rspack_benchmark --example module_graph_rebuild_memory \
  > .bench/results/memory-0-baseline.txt
ROTATE=1 LOOKUP_LOOP=50 cargo run --profile release-debug -p rspack_benchmark --example module_graph_rebuild_memory \
  > .bench/results/memory-rotate-0-baseline.txt

# ── B. ~/projects/rspack-ecosystem-benchmark 端到端基线 ─────────────────
pnpm run build:cli:release
RSPACK_WORKTREE=$PWD

cd ~/projects/rspack-ecosystem-benchmark
rm -rf output output-0-baseline
RSPACK_DIR="$RSPACK_WORKTREE" node bin/cli.js bench
cp -r output output-0-baseline
```

---

## 三、Stage 1：数据结构彻底改造（渐进式 `ModuleView<'a>` 迁移，独立提交）

> **本阶段铁律**：**只改数据结构、内存布局、CSR、Artifact 扁平化与访问接口，暂不改 `make` 阶段 `TaskLoop` 并发度与 `seal` 阶段 Pass 并行度**——既保证出了问题 100% 归因到数据结构，又能通过 4 个内部子提交（`1A → 1B → 1C → 1D`）让 `ModuleView<'a>` 平滑过渡，每一步 `cargo check --workspace` 全绿。

### Step 1A：`NormalModule` / `ConcatenatedModule` 字段瘦身底座
1. **落地 `ResolvedModuleEffect`（`-96 B`）**：按 [normal-module-slim-plan.md](./normal-module-slim-plan.md) 将 `module_type` + `effect_indices` + `loaders` + `loader_metadata` + `extract_source_map` 合并为规则级去重缓存的 `Arc<ResolvedModuleEffect>`，`run_loaders` 改为切片借用。
2. **落地 `[AtomicU32; 2]` + `OnceBox<NormalModuleExtra>` + 删除 `SourceSizeCache`（`-160 B` / `-120 B`）**：按 [normal-module-once-box-plan.md](./normal-module-once-box-plan.md) 改造 `NormalModule` 与 `ConcatenatedModule::cached_size: f64`，整文件删除 `crates/rspack_core/src/utils/source_size_cache.rs` 与废弃 `debug_id`。
3. **8 B 字符串瘦指针化（`-40 B`）与静态 `Option<FactoryMeta>`**：
   - `pub type ModuleLayer = rspack_intern::Atom;`（`crates/rspack_core/src/lib.rs:327`）；
   - 新增基于 `triomphe::ThinArc<(), u8>` 的 8 B `ThinStr`，将 `NormalModule::{request, user_request}` 改为 `Option<ThinStr>`，`raw_request` 改为 `Atom`；
   - 将 `RstestPlugin::optimize_dependencies`（`crates/rspack_plugin_rstest/src/plugin.rs:187`）对 `factory_meta` 的 Seal 越界写迁入 `SideEffectsStateArtifact`，使 `factory_meta` 退化为纯静态 `Option<FactoryMeta>`（1 B `Copy`）。

### Step 1B：`SegmentVec`、`ModuleIdx`、`16 B ModuleMeta`、双向 `CSR` 与伴随 Artifact 扁平化
1. 扩展 `StealCell::{empty, restore}`，实现 `crates/rspack_core/src/module_graph/segment_vec.rs`（`SegmentAllocator`、`Segment<T>`、`RawSegment<T>`、`SegmentVec<T>`、`SegmentOverlayTable<V>`、`ModuleBitSet`）与 `module_index.rs`（高 12 位带标签的 `ModuleIdx(NonZeroU32)`、`papaya::HashMap<ModuleIdentifier, ModuleIdx, FxBuildHasher>`、`SharedModuleIndexTable`）；升级 `PagedSlots` / `DenseIdOverlayMap` 走 `idx.slot_index()`。
2. 实现 `16 B` `ModuleMeta`（`identifier` 8 B + `PackedBuildMeta(u32)` 4 B + `BuildInfoFlags(u16)` 2 B + `Option<FactoryMeta>` 1 B + `source_types_bits: u8` 1 B，单段 `4 KB`）。
3. 实现 `CompactConnectionSet` 与 `FrozenAdjacencyCsr`（在 `finish_module_graph_pass` 后无条件调用 `freeze_adjacency()` 冻结出/入边切片并投影新增段的 `ModuleMeta`），扁平化 `ExportsInfoArtifact`、`AsyncModulesArtifact`、`ImportedByDeferModulesArtifact`，并同步维护 `cutout` / `reset` 清槽防 ABA 契约；在 `compiler/mod.rs` 的持久化 `Meta` 中接入 `last_module_count` / `last_connection_count` 预分配提示。

### Step 1C：`ModuleView<'a>` 中间兼容态平滑迁移 + `build_results` 独立拆表（核心过渡技巧）
为了避免一次性修改全仓 20+ 个 crate 的几百处调用导致长时间无法编译，采用**「先上双指针视图 `ModuleView<'a>` 兼容旧 trait，再拆 `build_results` 表，最后收口 `enum ModuleKind`」**的三步桥接法：

1. **第一小步：引入 `16 B` `ModuleView<'a>` 并提供同名方法集**：
   ```rust
   #[derive(Clone, Copy)]
   pub struct ModuleView<'a> {
     pub module: &'a Module,                  // 过渡期第一小步可先指向 &'a dyn LegacyModule，1D 切为 &'a Module
     pub build_result: &'a ModuleBuildResult, // 8 B
   }
   ```
   - 在 `ModuleView<'a>` 上直接实现 `DependenciesBlock`、`Diagnosable` 以及与旧 `&dyn Module` **100% 同名同签名**的固有方法：`.identifier()`、`.module_type()`、`.build_info()`、`.build_meta()`、`.build_result()`、`.get_dependencies()`、`.get_blocks()`、`.source_types()`、`.size()`、`.readable_identifier()`、`.lib_ident()`、`.name_for_condition()`、`.as_normal()`、`.downcast_plugin_ref::<T>()`；
   - 让 `ModuleGraph::module_by_identifier` / `module_by_idx` / `modules()` 返回 `ModuleView<'a>`（`Copy` 16 B 寄存器值）：
     - 全仓 80% 形如 `let m = mg.module_by_identifier(&id)?; m.build_info()` 的链式调用**零改动直接编译通过**；
     - 剩余 20% 显式写了 `&ModuleRef` 或 `&dyn Module` 参数类型的辅助函数（集中在 `rspack_ids`、`rspack_plugin_javascript`、`rspack_plugin_split_chunks`、`rspack_plugin_rsdoctor`、`rspack_binding_api/src/stats`），按 crate 逐个把形参替换为 `ModuleView<'_>`，每改完一个 crate 都能独立 `cargo check -p <crate>` 验证！
2. **第二小步：将 `build_result` 正式剥离进 `build_results: SegmentVec<Arc<ModuleBuildResult>>`（`8 B/槽`，`2 KB/段`）**：
   - 将构建签名切换为外部传入 `&mut ModuleBuildResult`（或构建期上下文 `BuildingModule { module: OwnedModuleSlot, build_result: UniqueArc<ModuleBuildResult> }`）；
   - `factorize` 创建模块时 **0 `ModuleBuildResult` 分配**；`ModuleBuildCache::restore` 命中直接将缓存的 `Arc<ModuleBuildResult>` 填入 `build_results[idx]`；未命中才分配 `UniqueArc<ModuleBuildResult>` 执行 `build()` 并在 `finish()` 时 `into_arc()` 存入 `build_results[idx]`。

### Step 1D：收口 `#[repr(align(64))] struct Module` + `enum ModuleKind` + `MakeArena` + N-API `ModuleBindingGuard`
1. 将 `rspack_core` 内置的 6 种核心模块（`Normal(NormalModuleData)` inline `88 B`；`Concatenated` / `External` / `Context` / `Raw` / `SelfModule` 内部套 `Box<...>`）正式收敛为 **`#[repr(align(64))] pub struct Module`（精确 `128 B`）+ `pub enum ModuleKind`**；
2. 为下游独立插件 crate 的 10 种模块（MF 5 种、DLL 2 种、RSC、ExtractCss、LazyCompilation）提供解耦 trait `PluginModule` 并接入 `ModuleKind::Plugin(Box<dyn PluginModule>)`，彻底删除旧 `ModuleRef(Arc<dyn Module>)`；
3. 落地 `Arc<MakeArena>`（定址持有 `Box<RawSegment<Module>>`）+ Tokio OS 线程 `TlsCursor` + `OwnedModuleSlot`（使 `NormalModule` 构建全程 0 `Box`、0 `Arc`）；`rspack_binding_api` 侧遵循 **1.2 节准则**，在段定址不搬迁前提下可直接用轻量裸指针 `POC-UNSAFE` 快速桥接 `(Module, ModuleBuildResult)`，暂不在 PoC 期耗费工时实现完整双态 `ModuleBindingGuard`；
4. 将 4 个最热 Seal Pass（`FlagDependencyExports`、`FlagDependencyUsage`、`CodeSplitter`、`ModuleConcatenation`）的图遍历切换至 `ModuleIdx` + `16 B ModuleMeta` + `CSR`。

### Stage 1 提交门禁与独立 Commit
```bash
cargo fmt --all --check
cargo check --workspace --all-targets --features allocative
pnpm run lint:rs
pnpm run test:rs
pnpm run build:cli:dev
pnpm --dir tests/rspack-test run test:base
pnpm run test:hot
pnpm --dir tests/rspack-test run test -t "cacheCases"
```
全部通过后**单独提交 Stage 1**（例如：`refactor(core): flatten ModuleGraph with static 128B Module enum, 16B ModuleMeta, CSR, and split build_results table`）。

---

## 四、Stage 2：Make 阶段无锁直线并发改造（独立提交 + Bench Gate 1）

详细并发设计对齐 [make-parallel-architecture.md](./make-parallel-architecture.md)：

### 2.1 核心改造项
1. **整文件删除 `TaskLoop` 单写者调度器**：
   - 删除 `crates/rspack_core/src/utils/task_loop.rs` 及 `FactorizeTask / FactorizeResultTask / BuildTask / BuildResultTask / ProcessDependenciesTask` 的五段跨 `unbounded_channel` 装箱接力，收敛为单一无装箱直线 `async fn run_make_job(...)`；
   - 子依赖统一通过 `tokio::spawn` 推入 Tokio 任务队列（不在父任务内联递归调用 `module_factory`），利用 Tokio work-stealing 将 `resolve + create_module_class + TlsCursor 占槽 + mimalloc 建段 + build` 自然打散到所有 OS 核心。
2. **`papaya` 无锁前置去重 + 启动逻辑预留零争用建段**：
   - 在 `create_module_class` 前先用 `NormalModule::create_identifier(&data, modifiers)` 查 `papaya::HashMap`（`FxBuildHasher`）`id_to_idx` 无锁原子认领——80–90% 重复依赖边在分配 `Module` 前当场早退，彻底删除 `ModuleBuildRegistry::claimed_modules`；
   - `make` 启动前单线程为前 `W` 个 Tokio OS 线程逻辑预留 `reserved_seg_ids`（0 字节物理内存预分配），启动瞬间各线程凭 `tls.thread_slot` 零原子认领首段；极少数 `LazyCompilation` / `Delegated(scope)` 后置替换或 `Deferred` 边触发 `OwnedModuleSlot::drop` 同线程 LIFO 尾槽回退。
3. **双层 `Semaphore` 限流 + 分片 `StagingShard` 无锁归并**：
   - 纯 CPU 重算段（SWC parse / transform）受 `Semaphore(num_cpus)` 保护，进入 JS Loader / Hook `.await` 前释放 CPU 许可并受可选 TSFN 背压许可保护；
   - 构建产出的边（`StagedEdge`）、依赖（`BoxDependency`）、`build_result: Arc<ModuleBuildResult>`、`FactorizeInfo`、`file_counter_delta` 全部写入无争用的分片 `StagingShard`。
4. **`make` 末极薄收尾**：
   - `active_jobs` 归零后执行 `Arc::try_unwrap(arena)`（运行时强证明零在途写指针），将全部 `Box<RawSegment<Module>>` 零拷贝转回 `Box<Segment<Module>>` 挂入 `modules.spine`；
   - 并行填充 `build_results` 段、按新增段单遍并行投影 `16 B` `ModuleMeta`（2 万模块 316 KB `< 0.1 ms`）、并行压平写入 `connections/dependencies` 构建确定性排序的 `FrozenAdjacencyCsr`、4 路并行归并 `FileCounter`。
5. **`ModuleExecutor` 解耦与 Watch `cutout` 闭环**：
   - 删除 `module_executor/overwrite.rs`，改为 `RepairObserver` 机制，与主图隔离独立的 `SharedModuleIndexTable`；验证 Watch `cutout` 整段 `seg_live == 0` 释放归还 `empty_segs` 及 `seg_generations` 递增。

### 2.2 验证、独立提交与 **Bench Gate 1（对比改造前 `baseline`）**
1. **正确性与确定性门禁**：跑通 Stage 1 全部测试集 + `watchCases` + `loaderCases`，并校验同一生产项目连续 5 次冷构建产物字节级 100% 一致；随后**单独提交 Stage 2**（例如：`perf(core): replace make TaskLoop with lock-free parallel pipeline and MakeArena`）。
2. **执行第六节全套 Benchmark（归档为 `2-make-parallel`）并与 Stage 0 `baseline` 全面对比**：
   - 重点观测 `build_module_graph`、`persistent_cache_restore`、`bundle@threejs-10x-development`（`walltime`）、`10000_development-mode`、`arco-pro_development-mode`、`rome_development-mode` 的总耗时降幅与峰值 RSS 降幅。

---

## 五、Stage 3：Seal 阶段全链路并行化改造（独立提交 + Bench Gate 2）

详细并发设计对齐 [seal-parallel-architecture.md](./seal-parallel-architecture.md)，充分榨干 `16 B ModuleMeta (4 KB/段)` + `128 B Module (32 KB/段)` + `8 B build_results (2 KB/段)` + `FrozenAdjacencyCsr` 的只读共享与段级局部性：

### 3.1 第 1 层：Per-Module Seal Artifact 对齐 `ModuleIdx` + 按 `Segment(256)` 原地无锁并行写
1. 将 `ChunkGraphModule`、`ModuleIdsArtifact`、`CgmHashArtifact`、`CodeGenerationResults`、`CgmRuntimeRequirementsArtifact`、`SideEffectsStateArtifact` 全部对齐为按 `ModuleIdx.slot_index()` 索引的扁平数组 / `SegmentVec`；
2. 将 `CreateModuleHashes`、`SideEffectsFlag::finish_modules`、`CodeGeneration` + `process_modules_runtime_requirements` 改造为 `par_chunks_mut(256)` 原地写入各自独占的结果段，**彻底消灭所有「并行算 `Vec` → 单线程循环 `HashMap::insert` + `rehash`」的串行归并墙**；
3. **Per-Segment Cache-Hot 流水融合**：在无 `code_generation_dependencies` 且无 `after_code_generation` JS hook 的常规模块上，同一 Rayon 任务算完 `CodeGenerationResult` 后趁 L1/L2 热缓存当场计算该模块的 `runtime_requirements`，省去一次全图冷扫与同步栅栏；
4. **基于紧凑 `build_results` 表的 `CreateModuleAssetsPass` 提速与提前并行**：直接流式扫描 `2 KB/段` 的 `build_results` 指针表（8 个模块/Cache Line，完全不碰 `128 B` 的 `modules` 表），并与后续 Chunk 产物阶段解耦并行。

### 3.2 第 2 层：核心串行图算法内部并发化 + 跨 Pass DAG 并行
1. **`FinishModules` 内部 Pass 级 DAG 并行 + 并行 BFS**：
   - 并行执行 **`InferAsyncModulesPlugin` ∥（`FlagDependencyExportsPlugin` → `SideEffectsFlag::finish_modules`）**；
   - `InferAsyncModulesPlugin` 扫连续 `4 KB` `ModuleMeta` 段获取 TLA 种子，沿 `CSR` 入边做层次同步并行 BFS（`AtomicModuleBitSet` 去重）；
   - `FlagDependencyExportsPlugin` 与 `FlagDependencyUsagePlugin` 将每轮活跃 `batch` 按 `idx.seg_id()` 分桶，每个 Rayon 任务独占该段 `&mut Segment<ExportsInfoData>` **原地修改**，彻底消灭 `ExportsInfoData::clone()` 与 `std::mem::take` 搬运。
2. **`BuildChunkGraph`（`CodeSplitter`）并发化**：
   - `prepare()` 按 `ModuleIdx` 扁平并行直填；`available_modules` 直接复用 `ModuleBitSet`（删除 `CodeSplitter` 自建的字符串双向哈希表）；`assign_depths` 改为 `CSR` + `Vec<AtomicU32>` 层次同步并行 BFS；互不重叠 Entry / 异步子图并发展开，`pre_order_index` 保留极薄一遍 `CSR` DFS（`< 1 ms`）严守 100% 产物确定性。
3. **`ModuleConcatenationPlugin`（Scope Hoisting）三步并发化**：
   - **Step A（静态资格并行预筛）**：Rayon 按 `4 KB` 段并行扫 `16 B ModuleMeta` + `CSR` 生成 `Vec<ConcatEligibility>`；
   - **Step B（候选组并行探索 + 确定性选组）**：按连通分量/Chunk 并行探索候选组，统一按（组大小 + root `ModuleIdentifier`）确定性选组；
   - **Step C（独占 Seal 段并行落盘）**：各 Rayon Worker 从 `seg_id >= make_end_seg` 领取独占 Seal 段并行写入 `ModuleKind::Concatenated`、`build_results` 与 `metas`，`reset()` 时整段 `O(1)` 丢弃。

### 3.3 验证、独立提交与 **Bench Gate 2（同时对比 Stage 2 与改造前 `baseline`）**
1. 跑通全量 Rust / JS 测试（重点含 `hotCases`、`watchCases`、`cacheCases`、`configCases/split-chunks`、`configCases/scope-hoisting`），连续 5 次生产冷构建产物 hash 100% 一致；随后**单独提交 Stage 3**（例如：`perf(core): parallelize seal passes and graph algorithms over segmented ModuleGraph`）。
2. **执行第六节全套 Benchmark（归档为 `3-seal-parallel`），同时对比 Stage 2（纯 Seal 并行净收益）与 Stage 0 `baseline`（全链路累计总收益）**。

---

## 六、标准化 Benchmark 对比手册（Stage 2 & Stage 3 通用执行脚本）

每次到达 **Bench Gate 1（Stage 2 完成后）** 和 **Bench Gate 2（Stage 3 完成后）**，设置 `STAGE_TAG`（分别为 `2-make-parallel` 和 `3-seal-parallel`）按下面完全一致的命令跑满两套基准：

### 6.1 仓库内置 CI Benchmark（`walltime` + `benches` + 内存快照）

```bash
cd /Users/bytedance/.t3/worktrees/rspack/t3-b4e37a36-e22471b2b47db700
export STAGE_TAG="2-make-parallel" # Stage 3 时改为 "3-seal-parallel"

# 1) 多核端到端真实墙钟基准 (--bench walltime: threejs-10x-development & threejs-10x-production-sourcemap)
#    自动打印相对 Stage 0 baseline 的百分比变化，并保存当前阶段基线供下一阶段对比
BENCH_MODE=walltime RSPACK_BENCHCASES_DIR=$PWD/.bench/rspack-benchcases \
  cargo bench -p rspack_benchmark --bench walltime -- \
  --baseline baseline --save-baseline "$STAGE_TAG" \
  | tee ".bench/results/walltime-${STAGE_TAG}.txt"

# 2) 单阶段 & 图 API 基准 (--bench benches: Criterion 墙钟对比 baseline)
BENCH_MODE=walltime RSPACK_BENCHCASES_DIR=$PWD/.bench/rspack-benchcases \
  cargo bench -p rspack_benchmark --bench benches -- \
  "build_module_graph|module_graph_api|persistent_cache_restore|flag_dependency_exports|flag_dependency_usage|build_chunk_graph|split_chunks|create_concatenate_module|concatenate_module_code_generation|create_module_ids|create_module_hashes|runtime_requirements|create_module_assets|bundle@threejs|bundle@basic-react|bundle@css" \
  --baseline baseline --save-baseline "$STAGE_TAG" \
  | tee ".bench/results/benches-${STAGE_TAG}.txt"

# 3) (可选，Linux / 已装 CodSpeed Valgrind 环境) CI Simulation 指令数精确对比
# pnpm run build:bench:main
# pnpm run bench:rust:local | tee ".bench/results/codspeed-${STAGE_TAG}.txt"

# 4) 图内存占用与 Watch 50 轮旋转增量重编内存对比
cargo run --profile release-debug -p rspack_benchmark --example module_graph_rebuild_memory \
  > ".bench/results/memory-${STAGE_TAG}.txt"
ROTATE=1 LOOKUP_LOOP=50 cargo run --profile release-debug -p rspack_benchmark --example module_graph_rebuild_memory \
  > ".bench/results/memory-rotate-${STAGE_TAG}.txt"
```

*(Stage 3 完成后，可额外跑一条 `--baseline 2-make-parallel` 单独提取纯 Seal 并行化在每个 Stage 上的独立加速比。)*

---

### 6.2 外部生态端到端基准（`~/projects/rspack-ecosystem-benchmark`）

```bash
# 1) 在当前 Rspack 工作树编译完整的 Release CLI 与 JS 产物（严禁混用 dev 构建）
cd /Users/bytedance/.t3/worktrees/rspack/t3-b4e37a36-e22471b2b47db700
export STAGE_TAG="2-make-parallel" # Stage 3 时改为 "3-seal-parallel"
pnpm run build:cli:release
RSPACK_WORKTREE=$PWD

# 2) 进入 ~/projects/rspack-ecosystem-benchmark 运行基准并归档
cd ~/projects/rspack-ecosystem-benchmark
rm -rf output "output-${STAGE_TAG}"

# 全量运行（与 .github/workflows/ecosystem-benchmark.yml 一致）；
# 若需快速迭代核心高密度用例，可追加 --job 过滤：
#   10000_development-mode / 10000_production-mode / 10000_development-mode_hmr
#   arco-pro_development-mode / arco-pro_production-mode
#   rome_development-mode / rome_production-mode
RSPACK_DIR="$RSPACK_WORKTREE" node bin/cli.js bench
cp -r output "output-${STAGE_TAG}"
```

#### 同机 JSON 指标精确对比脚本（消除远端机器噪声，每个阶段直接输出 Markdown 对比表）
```bash
node -e '
const fs = require("fs");
const path = require("path");
const baseDir = process.argv[1];
const currDir = process.argv[2];
for (const file of fs.readdirSync(baseDir).sort()) {
  if (!file.endsWith(".json")) continue;
  const base = JSON.parse(fs.readFileSync(path.join(baseDir, file), "utf8"));
  const currPath = path.join(currDir, file);
  if (!fs.existsSync(currPath)) continue;
  const curr = JSON.parse(fs.readFileSync(currPath, "utf8"));
  console.log(`\n=== ${file.replace(/\.json$/, "")} ===`);
  for (const key of Object.keys(base)) {
    const b = base[key]?.mean ?? base[key];
    const c = curr[key]?.mean ?? curr[key];
    if (typeof b === "number" && typeof c === "number" && b > 0) {
      const diff = (((c - b) / b) * 100).toFixed(2);
      console.log(`  ${key.padEnd(28)} base=${b.toFixed(2).padStart(10)}  curr=${c.toFixed(2).padStart(10)}  (${diff > 0 ? "+" : ""}${diff}%)`);
    }
  }
}
' ~/projects/rspack-ecosystem-benchmark/output-0-baseline "output-${STAGE_TAG}"
```

---

## 七、分阶段里程碑交付汇总表

| 阶段 | Git 提交边界 | 核心验证关注点 | 预期主要收益项 |
| --- | --- | --- | --- |
| **Stage 0** | 无代码改动 | 锁定同机 `output-0-baseline` 与 Criterion `baseline` | 建立零噪声对比锚点 |
| **Stage 1** | **Commit 1**（可内分 `1A~1D` 4 个子提交） | 全量 Rust/JS 测试通过；静态尺寸断言 `16 B / 128 B / 8 B / 16 B` 成立；记录全部 `POC-UNSAFE` 点 | 图与模块内存大幅下降（`NormalModule` `424 B → 128 B`、消除 `Arc<dyn Module>` 与 `SourceSizeCache`、持久化缓存 `restore` 零废分配）、CSR + `16 B ModuleMeta` 局部性收益 |
| **Stage 2** | **Commit 2** + **Bench Gate 1** | 对比 `baseline`：`build_module_graph`、`walltime`（`threejs-10x-dev`）、`ecosystem-benchmark` 各 `*_development-mode` 及 HMR | `make` 阶段多核扩展性彻底打开，消除 `TaskLoop` 单写者 channel 串行墙、`claimed_modules` 双重哈希表与 80%+ 重复依赖边模块构造 |
| **Stage 3** | **Commit 3** + **Bench Gate 2** | 同时对比 `Stage 2` 与 `baseline`：`walltime`（`threejs-10x-prod`）、18 个 Seal Stage 微基准、`ecosystem-benchmark` 各 `*_production-mode` | Seal 20 个 Pass 消除 `HashMap` 串行归并墙与 `ExportsInfo` 克隆搬运，Tree-shaking / `CodeSplitter` / Scope Hoisting / `CodeGen` 多核墙钟耗时全面下降 |

---

## 八、PoC 最终结论输出模板（必须包含 `unsafe` 绕过清单）

PoC 跑完 Stage 3 Bench 后，最终输出的总结报告必须固定包含以下 **3 个部分**：

1. **分阶段性能与内存实测对比表**：
   - 仓内 CI Benchmark（`walltime` `threejs-10x` + `benches` 各单阶段 + `module_graph_rebuild_memory`）：`Baseline` vs `Stage 2 (Make 并发)` vs `Stage 3 (Make + Seal 并发)`；
   - `~/projects/rspack-ecosystem-benchmark`（`10000` / `arco-pro` / `rome` 的 dev、prod、hmr 耗时与峰值 RSS）：`Baseline` vs `Stage 2` vs `Stage 3`。
2. **全量 `POC-UNSAFE` 绕过问题与正式化收敛清单**（由 `rg -n "POC-UNSAFE" crates/` 自动扫描核对，零遗漏）：

   | 编号 | 代码位置 (`file:line`) | 用 `unsafe` 绕过的具体问题 | PoC 依赖的物理安全前提 | 正式合入 `main` 时的 Safe 收敛方案与工作量评估 |
   | --- | --- | --- | --- | --- |
   | `U01` | 例：`rspack_binding_api/src/module.rs` | N-API `ModuleHandle` 暂用定址裸指针直指 `(Module, ModuleBuildResult)`，绕过重构双态 `ModuleBindingGuard` | `Box<Segment>` 定址永不搬迁，测试期内无插件跨 `cutout` 悬垂读 | 补齐 `ModuleBindingGuard::{Owned, ReadOnly}`（持 `Weak` + `seg_generation`） |
   | `U02` | 例：`Async Hook / Plugin 桥接处` | 局部 `transmute` 擦除 `ModuleView<'a>` 生命周期，绕过 `'a` 向顶层 Hook Trait 级联传染 | 调用窗口内 `SegmentModuleStore` 处于冻结只读存活态 | 调整对应 Hook Trait GAT / 生命周期参数或传 `(ModuleIdx, &ModuleGraph)` |
   | `U03` | 例：`Seal 分桶并行写` | 按 `seg_id` 分桶后用 `SyncPtr` 原地并行 `&mut` 写，绕过手写安全借用分割迭代器 | 分桶算法严格保证每个 `seg_id` 仅分配给唯一 Rayon 任务 | 在 `SegmentVec<T>` 上封装 30 行安全的 `par_visit_buckets_mut` API |

3. **架构收益归因与正式排期建议**：明确哪些改动贡献了最大收益（可立即拆独立小 PR 先上 `main`），哪些 `POC-UNSAFE` 收敛成本最低/最高。
