# Rspack Make 阶段并发架构设计

> 本文档是 Rspack 扁平化与全阶段并发改造系列架构文档之一，聚焦 **Make 阶段（`BuildModuleGraphPhasePass`）如何基于 `SegmentAllocator` + Worker 独占 `Box<Segment>` 彻底移除旧 `TaskLoop` 调度器，升级为无装箱直线并发流水线**。
>
> 配套文档：
> - 核心数据结构与内存布局：[module-graph-data-structures.md](./module-graph-data-structures.md)
> - Seal 阶段并发架构：[seal-parallel-architecture.md](./seal-parallel-architecture.md)
> - 去 Webpack 硬隔离的流式流水线架构：[streaming-pipeline-architecture.md](./streaming-pipeline-architecture.md)
> - 公开 API 裁撤清单与流式替代模型：[streaming-pipeline-api-removals.md](./streaming-pipeline-api-removals.md)
> - 总执行方案与 Benchmark：[module-graph-flat-plan.md](./module-graph-flat-plan.md)

---

## 一、现状瓶颈：为什么 `TaskLoop` 调度器已失去存在意义

当前 Make 阶段的 `repair` 驱动依赖 `crates/rspack_core/src/utils/task_loop.rs`（`TaskType::Main` / `TaskType::Background` + `mpsc::unbounded_channel<WorkerMessage>` + `Box<dyn Task<Ctx>>`），其本质是为了规避**单写者 `ModuleGraph`（`&mut TaskContext`）**而引入的折中：
1. **单写者串行瓶颈**：每个模块被硬拆成 `FactorizeTask(Bg) → FactorizeResultTask(Main) → BuildTask(Bg) → BuildResultTask(Main) → ProcessDependenciesTask(Main)`，每次写图都必须跨 `unbounded_channel` 回到单一 `Main` 协程排队；
2. **异步钩子阻塞写者**：`succeed_module`、`still_valid_module` 等异步钩子同样串行卡在唯一 `Main` 协程上，执行 JS 回调期间阻塞其他已完成 `Build` 的模块入图与派发子依赖；
3. **堆分配与虚派发开销**：每个阶段步骤都要装箱成 `Box<dyn Task<Ctx>>` 经由 channel 接力，且为了在并行 `Factorize` 期间去重，还额外维护了一张全量并发哈希表 `ModuleBuildRegistry::claimed_modules`（`factorize.rs:106`）；
4. **N-API 构建期依赖散落裸指针**：`Box<NormalModule>` 在任务间反复 move，构建期 JS 回调依赖 10 处散落 `NonNull<dyn Module>` 裸指针桥接。

当 [module-graph-data-structures.md](./module-graph-data-structures.md) 中的 **`StealCell` 分段 `SegmentVec<T>`（`[Option<T>; 256]` + `empty_segs: Vec<u32>`）+ Worker 独占 `WorkerModuleSegments`（`Box<Segment<T>>`）+ 并发 `id_to_idx` + Worker 独占 `LocalShard`** 就位后，不再存在单写者 `Main` 协程与 `Background` 的割裂——**现有 `TaskLoop` 调度器不再有任何意义，可直接整文件删除**。

---

## 二、改造后的直线并发 `async` 流水线

每个模块的构建从多段跨 channel 接力，收敛为**一条无装箱、零 channel 往返的直线 `async` 流水线**：

```text
MakeJob（Entry / DependencyGroup）
  │
  ├─ 1. factorize()（resolve + module_factory.create）
  │
  ├─ 2. 抢占并发 id_to_idx（insert_if_vacant 一步完成去重 + 分配 ModuleIdx）
  │     └─ 胜出者从本 Worker 独占的 WorkerModuleSegments 顺序占槽（next_off += 1）
  │        直接通过 &mut 写入初始 ModuleMeta + NormalModuleData（或 Other）
  │
  ├─ 3. build(&mut slot)
  │     ├─ 纯 Rust 路径（内置 SWC parse/transform）：全程纯 &mut，零锁、零原子；CPU 重算受 Semaphore(num_cpus) 保护
  │     └─ JS 回调窗口（buildModule / JS Loader / Parallel Worker）：
  │        释放 CPU 许可 → 通过 ModuleBindingGuard::Owned 零拷贝暴露段内槽位指针
  │        → .await JS 返回/unwind 后 RAII 写锁置 None → Rust 安全恢复 &mut
  │
  ├─ 4. succeed_module / still_valid_module（各 Worker 并发执行，不再串行卡单写者）
  │     └─ JS 回调同样复用 Owned 作用域守卫
  │
  ├─ 5. 段满冻结（若 next_off == 256）
  │     └─ 并发 make 期无需碰 spine，直接将整段 `(seg_id, Box<Segment>)` 推入本 Worker `LocalShard::finished_segs`
  │        （make 结束单线程一次性插回 `spine[seg_id] = StealCell::new(seg)`，此后直到 rebuild 全段只读）
  │     └─ 通过 `SegmentAllocator::acquire_empty_seg()` 从 `empty_segs: Vec<u32>` O(1) pop 下一全空段
  │
  ├─ 6. 提取并分组依赖（依赖、边、FactorizeInfo、built_module_ids、FileCounter 增量写本 Worker LocalShard）
  │
  └─ 7. 将子依赖 MakeJob 直接推入共享无锁工作队列，驱动后续模块发现
```

---

## 三、固定 Tokio Async Worker 池与双层限流

### 3.1 为什么采用「固定逻辑 Async Worker 池」而非绑定 Tokio OS 线程
- Rspack 的 `make` 阶段同时混杂 **磁盘/Resolver I/O**、**N-API TSFN `.await` 往返 JS 主线程** 与 **Rust 多核 SWC CPU 重算**；
- `.await` 跨挂起点可能被 Tokio 工作窃取调度到其他 OS 线程，因此不能依赖 `thread_local!` 持有独占写段；
- 将 `WorkerModuleSegments` 与 `LocalShard` 作为**固定 `W` 个长驻异步 Worker Task 的局部变量**，既能在 `.await` 间自由跨 OS 线程迁移，又始终保持单一异步任务独占所有权（纯 Safe Rust `&mut`）。

### 3.2 调度与限流模型
1. **Worker 数量**：`W = clamp(num_cpus * 2..4, 8, 64)`，在 I/O 与 TSFN 等待窗口保持充足并发度，同时控制独占空段内存上限（每 Worker 当前至多持有 1 个活跃段 ~80 KB）。
2. **无锁任务队列**：
   - 使用 `crossbeam_deque::Injector<MakeJob>` + `tokio::sync::Notify`（或本地 work-stealing 队列）分发强类型枚举 `MakeJob`，彻底消除 `Box<dyn Task<Ctx>>` 堆分配与虚调用；
   - 终止与错误控制：由 `active_jobs: AtomicUsize` 归零触发优雅收尾，由 `first_error: OnceLock<Error>` 实现无锁错误早停（各 Worker 领任务前检查 `first_error.get().is_some()` 立即退出）。
3. **双层并发限流**：
   - **CPU 重算层（`tokio::sync::Semaphore(num_cpus)`）**：仅包住纯 CPU 密集段（SWC parse / transform / 静态分析），进入 JS TSFN `.await` 前立即释放许可，使 JS 单线程 Loader 与 Rust 多核解析充分重叠，避免线程过度抢占与 L2/L3 Cache 抖动；
   - **TSFN 背压层（可选 `Semaphore`）**：在重 JS Loader 场景下限制在途 JS 回调总数，防止大量未决源码字符串堆积导致峰值 RSS 飙升。

---

## 四、Worker 独占段写入、`LocalShard` 与零拷贝收尾

### 4.1 预分配段领用、只读 `spine` 与零伪共享写入
- **启动前 1:1 预分配**：`repair` 启动前通过 `default_prealloc_segments(last_module_count_hint, Some(W))` 确保至少预分配 `W` 个全空段（见 [module-graph-data-structures.md](./module-graph-data-structures.md#24-按线程池大小--持久化缓存-hint-预分配-segment)）；
- **并发 `make` 期 `spine` 全程只读（`&spine`）**：`repair` 启动前（单线程 `&mut`）为每个 Worker 分配初始独占 `Box<Segment>`；整个并发 `make` 期间 `spine: Box<[StealCell<Box<Segment<T>>>; 4096]>` 仅作共享不可变读（读未失效旧段零锁零原子零 `unsafe`）；
- **O(1) 换段与零伪共享**：每写入 256 个模块仅触发 1 次 `empty_segs: Mutex<Vec<u32>>` 的 O(1) `pop()`（摊销成本 < 0.1 ns/模块），已写满的 `(seg_id, Box<Segment<T>>)` 先暂存进 `LocalShard::finished_segs`（`Box` 堆地址不变，N-API `Owned` 守卫照旧零拷贝），不同 Worker 写入的段天然物理隔离 16–64 KB（零伪共享、零 `realloc`）；
- **取消与异常安全**：若某模块在 `build` 期间报错或被 cancel，由于其所在段尚未放回 `spine`，直接在本 Worker 独占段内将 `slots[off]` 置回 `None`（`live -= 1`）并从 `id_to_idx` 移除条目即可，无任何跨线程脏读风险。

### 4.2 Worker-Local `LocalShard`（高频细粒度产物无锁聚合）
模块构建产生的满段、边、依赖与文件统计不再每次争抢全局结构，全部 `Vec::push` 进本 Worker 独占的 `LocalShard`：
- `finished_segs: Vec<WorkerModuleSegments>`（本轮写满 256 槽的完成段，收尾时一次性放回 `spine`）
- `staged_edges: Vec<StagedEdge>`（源 `ModuleIdx`、依赖 ID、解析目标 `ModuleIdx`、连接元数据）
- `staged_dependencies: Vec<BoxDependency>`
- `factorize_infos: Vec<(ModuleIdx, FactorizeInfo)>`
- `built_module_ids: Vec<ModuleIdx>`
- `file_counter_delta`（文件 / 目录 / 缺失依赖增量）

### 4.3 并发去重与 `id_to_idx`
- `ModuleIndexTable::id_to_idx` 升级为并发无锁哈希表（如 `papaya::HashMap`）；
- `Factorize` 完成后，Worker 直接以 `insert_if_vacant(id, reserved_idx)` 一步完成「去重抢占 + 分配 `ModuleIdx`」：
  - 胜出者继续沿直线流水线执行 `build`；
  - 落败者（已被其他 Worker 抢占）直接复用已有 `ModuleIdx` 记录 `StagedEdge` 即可，同时彻底移除 `ModuleBuildRegistry::claimed_modules`。

### 4.4 `make` 结束零拷贝收尾与冻结
当 `active_jobs` 归零后，所有 Worker 退出并交回状态，进入轻量收尾：
1. **满段与尾段统一插回 `spine` 冻结**：单线程 `&mut` 将所有 Worker 的 `LocalShard::finished_segs` 与剩余未满尾段一次性写入 `spine[seg_id] = StealCell::new(seg)`（2 万模块仅 ~80 次指针写入，< 1 µs），此后直到下一次 `rebuild`（`cutout` / `reset`），整个模块存储只读冻结；
2. **并行压平构图**：直接消费各 Worker 的 `LocalShard`，按 `ModuleIdx` 并行压平写入 `connections` / `dependencies` 并一次性构建 `FrozenAdjacencyCsr`（节点出/入边按 `ModuleGraphConnectionId` 排序，确保下游 100% 确定性）；
3. **4 路并行归并 `FileCounter`**：直接合并各 Worker 的 `file_counter_delta`，消除单线程更新文件监控表的开销；
4. **切入 `seal_mode`**：`SegmentAllocator` 记录 `make_end_seg` 并置 `seal_mode = true`，随后无缝交棒给 [seal-parallel-architecture.md](./seal-parallel-architecture.md)。

---

## 五、构建期 JS 回调安全与可见性边界

1. **`Owned` 零拷贝作用域守卫**：
   - 由于 `Box<Segment<T>>` 堆地址终身不变，Worker 进入 `buildModule` / JS Loader / Parallel Worker / `succeedModule` 前，仅需将指向当前槽位的 `ScopedModulePtr` 装入 `Arc<RwLock<Option<ScopedModulePtr>>>`，通过 `ModuleBindingGuard::Owned` 暴露给 N-API（零拷贝、零 `NormalModuleData` 搬运）；
   - `.await` 结束（或 unwind）时 RAII 获取写锁将其置为 `None`，既保证在途 JS 调用（含 Parallel Worker 线程）完成后 Rust 才恢复 `&mut`，又杜绝逃逸闭包/`setTimeout` 在回调外篡改模块；
   - 同时携带 `fallback: ReadOnlyModuleGuard`，使 JS 插件缓存的 `Module` 对象在段冻结后的 `seal` / `processAssets` / `stats` 阶段无缝降级为只读访问。
2. **对外只读接口可见性**：
   - `make` 阶段 `build_module_graph_artifact` 由 `StealCell` 独占，外部不可直接读图；
   - `module_by_idx` / `module_by_identifier` 只查已发布到 `SegmentModuleStore` 的冻结段（对仍在构建中未发布的段返回 `None`），严格保持既有「可查到即已 build 完成」语义。

---

## 六、旧调度器删除与 `ModuleExecutor` 解耦清单

### 6.1 调度器清理清单
1. **整文件删除 `TaskLoop`**：
   - 删除 `crates/rspack_core/src/utils/task_loop.rs`（`Task`、`TaskType`、`TaskResult`、`TaskLoop`、`run_task_loop`）及 `crates/rspack_core/src/utils/mod.rs:38` 中的 `pub mod task_loop;`；
2. **删除 `repair/` 分段任务壳**：
   - 移除 `crates/rspack_core/src/compilation/build_module_graph/graph_updater/repair/` 中的 `FactorizeResultTask`、`BuildResultTask`、`ProcessDependenciesTask` 的 `impl Task` 包装壳与 `ModuleBuildRegistry`（已被并发 `id_to_idx` 吸收）。

### 6.2 解耦全仓唯一另一个调用方：`ModuleExecutor`
- 现状：除主编译 `repair` 外，全仓仅 `crates/rspack_core/src/compilation/build_module_graph/module_executor/` 复用 `run_task_loop`——通过 `module_executor/overwrite.rs` 的 `OverwriteTask` + `downcast_ref` 拦截 `FactorizeResultTask` / `ProcessDependenciesTask` 以通知 `ModuleTracker` 驱动 `importModule` 子图。
- 改造：
  1. 为共享直线 `repair` 流水线引入**静态泛型 `RepairObserver`**（零运行时开销）：
     - 主编译传入 `NoopObserver`（完全内联消除）；
     - `ModuleExecutor` 传入 `ExecutorObserver` 驱动 `ModuleTracker` 与 `importModule` 事件循环；
  2. 删除 `crates/rspack_core/src/compilation/build_module_graph/module_executor/overwrite.rs`；
  3. `ModuleExecutor` 保持独立 `SharedModuleIndexTable` 且仅预分配 `1` 段；
  4. `ModuleToLazyMake`（lazy barrel 按需展开）改为轻量细粒度并发状态，且登记 barrel 时顺手缓存其 `resolve_options / context / layer`（避免同一轮 `make` 内跨 Worker unlazy 需读取尚未归还 `spine` 的段）。

---

## 七、Watch / Incremental Rebuild 闭环

增量重建包含 `cutout`（单线程删旧）→ `repair`（增量建新）两步：
1. **`cutout` 独占清理**：
   - 单线程持有 `&mut`，将失效模块在 `SegmentModuleStore` 与 `module_graph_modules` 对应槽位 `slots[off].take()` 置为 `None`（`seg.live -= 1`），同步清理 `id_to_idx` 与全部按 `ModuleIdx` 索引的伴随 Artifact 中的条目；
   - 若 `seg.live == 0`（整段归零）：立即 `drop` 释放整段内存归还 OS、置空 `spine[seg_id]`、递增 `seg_generations[seg_id]` 并将 `seg_id` 压入 `empty_segs: Vec<u32>` 供下一轮并发 Worker 独占复用；
   - 若 `0 < seg.live < 256`（段内仍有存活旧模块）：保持 `Frozen` 只读留在 `spine`，记录进 `partial_segs: Vec<u32>`，**绝不压入 `empty_segs`**。
2. **`repair` 增量构建（区分并发路径与单线程小改动快路径）**：
   - **并发多 Worker 路径**：各 Worker **仅从 `empty_segs`（或 `next_seg`）领全空段**写入变更/新增模块，同时无锁只读 `spine` 中全部未失效的旧段——因为 `repair` 会立即读未变更父模块（`repair/mod.rs:43` → `process_dependencies.rs:50,92`）与 `lazy barrel`，而父模块常与被删文件同段，绝不可把半满段 `steal()` 走导致同段旧模块不可读；
   - **单线程小改动快路径（可选）**：当 Watch 改动很小（如 `< 64` 模块）直接走单线程 `&mut` rebuild 时，无需 `steal()`，直接对 `partial_segs` 调用 `spine[seg_id].try_write()` 原地回填 `None` 空槽（连 1 个新段都不开），N-API `ReadOnlyModuleGuard` 通过 `identifier` 判等防槽级 ABA。
3. **长跑稀疏旧段防碎片整理**：
   - 并发路径下单次小改动至多新开 1 段（~80 KB）；若长跑 dev server 累积大量稀疏只读旧段（如 `partial_segs` 空闲率 `> 50%` 且 `> 32` 段），在单线程 `cutout` 间隙执行一次轻量段整理即可，常态零开销。
