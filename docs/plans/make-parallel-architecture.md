# Rspack Make 阶段并发架构设计

> 本文档是 Rspack 扁平化与全阶段并发改造系列架构文档之一，聚焦 **Make 阶段（`BuildModuleGraphPhasePass`）如何基于 `Arc<MakeArena>` + Tokio OS 线程 TLS 轻量游标 + `OwnedNormalSlot` 收紧 `NormalModule` 热路径，彻底移除旧 `TaskLoop` 调度器，升级为无装箱直线并发流水线**。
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
3. **堆分配与虚派发开销**：每个阶段步骤都要装箱成 `Box<dyn Task<Ctx>>` 经由 channel 接力，每次 `finish()` 还要执行 `Arc::from(Box<dyn Module>)` 二次堆分配与拷贝，且为了并行 `Factorize` 去重额外维护了一张全量并发哈希表 `ModuleBuildRegistry::claimed_modules`（`factorize.rs:106`）；
4. **N-API 构建期依赖散落裸指针**：`Box<NormalModule>` 在任务间反复 move，构建期 JS 回调依赖 10 处散落 `NonNull<dyn Module>` 裸指针桥接。

当 [module-graph-data-structures.md](./module-graph-data-structures.md) 中的 **`Arc<MakeArena>`（`Box<[OnceLock<Box<RawSegment<NormalModule>>>; 4096]>` + `AtomicUsize`）+ Tokio OS 线程 `TlsCursor` + `BoxModule::{Normal(OwnedNormalSlot), Other(Box<dyn Module>)}` + 并发 `id_to_idx` + `make` 末单次 `Arc::try_unwrap` 冻结与并行投影 `16 B` `ModuleMeta`** 就位后，不再存在单写者 `Main` 协程与 `Background` 的割裂——**现有 `TaskLoop` 调度器不再有任何意义，可直接整文件删除**。

---

## 二、改造后的直线并发 `async` 流水线

每个模块的构建从多段跨 channel 接力，收敛为**一条无装箱、零 channel 往返的直线 `async` 流水线**：

```text
MakeJob（Entry / DependencyGroup）
  │
  ├─ 1. factorize()（resolve + module_factory.create）
  │     ├─ 95%+ NormalModule 热路径（`create_module_class` -> `NormalModule::new_boxed` 统一构造入口）：
  │     │  先用 NormalModule::create_identifier() 查并发 id_to_idx / claimed 去重（无替换型插件且非纯副作用 EsmImport 边）：
  │     │    ├─ 80–90% 重复依赖边直接早退（连 NormalModule 构造与 SideEffectsFlagPlugin::nmf_module 都省掉！）
  │     │    └─ 胜出者在当前 Tokio OS 线程同步访问 TlsCursor（~2 ns，绝不跨 .await）：
  │     │       next_off += 1 原地占槽写入 `Some(normal)`，直接产出 `BoxModule::Normal(OwnedNormalSlot)`
  │     │       （0 Box<NormalModule>、0 Arc；极少数 Delegated/LazyCompilation 替换或 Deferred 丢弃时 Drop 触发同线程 LIFO 尾槽回退）
  │     │       注：写满 256 槽时无需“放回全局 store”（建段时已定址在 MakeArena::segs[i]），直接领下一全空段覆写游标即可
  │     └─ <5% 外部工厂 / 插件模块：原封不动产出 `BoxModule::Other(Box<dyn Module>)`（不进 MakeArena，14 个插件 crate 0 改动）
  │
  ├─ 2. build(BoxModule)
  │     ├─ Normal(slot) 热路径：
  │     │  ├─ 整个 build 期全程直接通过强类型 slot_ptr 读写 NormalModule，不再访问 TLS（同线程 .await / work-steal / 外部唤醒均透明）
  │     │  ├─ `OwnedNormalSlot` 直接作为 `RunnerContext::module`（`'static + Send` 零拷贝，免改 `rspack_loader_runner` 与 `js_loader/context.rs`）
  │     │  ├─ 纯 Rust 路径（SWC parse/transform）：零锁、零原子；CPU 重算受 Semaphore(num_cpus) 保护
  │     │  └─ JS 回调窗口（buildModule / JS Loader / Parallel Worker）：
  │     │     释放 CPU 许可 → 通过 ModuleBindingGuard::Owned 零拷贝暴露段内 slot_ptr
  │     │     → .await JS 返回/unwind 后 RAII 写锁置 None → Rust 安全恢复 &mut
  │     └─ Other(boxed) 外部模块：原封不动走现有 `trait Module::build(self: Box<Self>)`
  │
  ├─ 3. succeed_module / still_valid_module（各异步任务并发执行，不再串行卡单写者）
  │     ├─ JS 回调同样复用 Owned 作用域守卫
  │     └─ 完成 `module.finish()`（或 `ModuleBuildCache::restore` 缓存命中）与 errored `build_meta` 回填后：
  │        ├─ Normal(slot)：`build_result` 完整留在 `NormalModule`，直接 `slot.commit()` 就地冻结（0 次 `Arc::from(Box)` 分配，返回 `CommittedNormal(idx)`）
  │        └─ Other(boxed)：照旧 `Arc::from(boxed)` 返回 `BuiltModule::Arc(ModuleRef)`，收尾按需写入稀疏表 `other_modules`
  │        注：`make` 期不维护 `ModuleMeta`
  │
  ├─ 4. 提取并分组依赖（依赖、边、FactorizeInfo、built_module_ids、FileCounter 增量写入线程/分片 staging 缓冲）
  │
  └─ 5. 将每个子依赖 MakeJob 通过 `tokio::spawn` 推入 Tokio 任务队列（绝不在父任务内联直接调用 `module_factory`）
        └─ 空闲 Tokio OS 工作线程通过 work-stealing 正常窃取排队任务，并在目标线程本地完成 `module_factory.create` + `TlsCursor` 占槽分配 + `build`
```

---

## 三、按 Tokio OS 线程的 TLS 游标 + `MakeArena` + 双层限流

### 3.1 为什么选「Tokio OS 线程 `TlsCursor` + `Arc<MakeArena>`」而非固定逻辑 Worker 池或裸 TLS `Box<Segment>`

1. **相较「固定 `W` 个逻辑 Async Worker 池传递 `WorkerModuleSegments`」**：
   - **零调度器耦合 + 充分释放 Tokio work-stealing**：子依赖的 `module_factory` **不在父任务中直接同步/内联执行，而是统一 `tokio::spawn` 放入 Tokio 任务队列**；空闲的 Tokio OS 工作线程可正常通过 **work-stealing** 窃取排队任务，在**该线程本地**完成 `resolve + module_factory.create + TlsCursor 占槽 + mimalloc 建段 + build`，天然把 `factory` 分配与编译负载打散到全部 OS 核心，避免父任务单线程热点；
   - **更少的尾段碎片**：每个参与 `make` 的 Tokio OS 工作线程最多保留 1 个未写满尾段（`num_cpus` 通常 8–16 个），远少于逻辑 Worker 数（32–64 个）；
   - **彻底聚焦 `NormalModule` 热路径，14 个外部插件 crate 0 改动**：`OwnedNormalSlot` 本身是 `'static + Send + DerefMut<Target = NormalModule>`，直接充当 `RunnerContext::module`，无需 `Box<NormalModule>` 或 `OwnedNormalModule` 包装枚举，且外部工厂照旧走 `Box<dyn Module>` → `Arc<dyn Module>`。
2. **为什么 TLS 只放轻量游标（`Weak<MakeArena>`），段所有权必须放在 `Arc<MakeArena>` 里**：
   - **单线程异步 `.await` 挂起即并发在途（与是否 work-steal 无关）**：同一条 Tokio OS 线程上 Task 1 拿了槽 0 并在 JS Loader / 文件 I/O 处 `.await` 挂起后，该线程立即切去跑 Task 2..256 把整段填满；此刻槽 0 仍在 `.await` 持有 `&mut` 指针，不能把段提前暴露进全局只读 `spine`（否则 Data Race），更不能按值 move `Box<Segment>`（Rust `Unique/noalias` retag 立刻导致在途裸指针 UB）；
   - **外部线程唤醒的跨线程迁移**：Rspack 中 JS Loader（Node 主线程 TSFN `wake()`）和磁盘 I/O（`spawn_blocking`）会经由 Tokio 全局注入队列唤醒到任意空闲 OS 线程，封装好的 `OwnedNormalSlot` 通过 `slot_ptr` + `Arc<MakeArena>` 天然免疫跨线程迁移与提前释放 UAF；
   - **主线程自动收回所有 OS 线程的未满尾段**：Rust `thread_local!` 只能由该 OS 线程自己访问，`make` 结束时主线程无法跨线程去其他 15 个 Tokio 线程的 TLS 掏尾段；通过 `MakeArena::segs: Box<[OnceLock<Box<RawSegment<NormalModule>>>; 4096]>` + `next_idx: AtomicUsize` 在建段时定址登记，主线程只需遍历 `0..next_idx` 即可一次收回全部满段与尾段；
   - **常驻线程零泄漏 & 多 Compiler 隔离**：Tokio 工作线程常驻不退出，TLS 仅持 `Weak<MakeArena>` + `session_id`，`make` 结束 `Arc::try_unwrap(arena)` 后旧 `Weak` 自动失效（零内存滞留），且多 `Compiler` / `ModuleExecutor` 并发互不串仓；
   - **定长 `OnceLock` 数组（64 KB）**：`Box<RawSegment>` 一旦通过 `OnceLock::set` 定址便永不搬迁、`UnsafeCell` 允许通过 `&RawSegment` 合法派生各槽 `slot_ptr`（100% 通过 Miri），且异常中断时由 Rust 自动 `Drop` 释放全部段，零手写 `Drop`（`ModuleExecutor` 小编译多占 64 KB 可接受）。

### 3.2 并发控制与双层限流
1. **终止与错误早停**：由 `active_jobs: AtomicUsize` 归零触发优雅收尾，由 `first_error: OnceLock<Error>` 实现无锁错误早停（各任务开始前检查 `first_error.get().is_some()` 立即退出，已占槽未提交的 `OwnedNormalSlot` 自动 `Drop` 清槽）。
2. **双层并发限流**：
   - **CPU 重算层（`tokio::sync::Semaphore(num_cpus)`）**：仅包住纯 CPU 密集段（SWC parse / transform / 静态分析），进入 JS TSFN `.await` 前立即释放许可，使 JS 单线程 Loader 与 Rust 多核解析充分重叠，避免线程过度抢占与 L2/L3 Cache 抖动；
   - **TSFN 背压层（可选 `Semaphore`）**：在重 JS Loader 场景下限制在途 JS 回调总数，防止大量未决源码字符串堆积导致峰值 RSS 飙升。

---

## 四、TLS 同步占槽、分片 Staging 与 `make` 末零拷贝冻结

### 4.1 逻辑槽位预留（零内存预分配）、`mimalloc` 按需建段与只读 `spine`
- **启动逻辑预留槽位（消除冷启动单 atomic 争用，0 字节内存预分配）**：`make` 启动前单线程预先为前 `W`（Tokio `num_workers`）个 OS 线程逻辑预留 `reserved_seg_ids`（`arena.next_idx` 初始设为 `W`，`segs[0..W]` 保持空 `OnceLock`、不预分配物理段）；启动瞬间各 Tokio OS 线程凭进程内一次性稳定编号 `tls.thread_slot = t` **零原子、零锁**认领专属 `(arena_idx = t, seg_id = reserved_seg_ids[t])`，彻底避免所有线程同时争抢 `next_seg` / `next_idx`；
- **`mimalloc` v3 线程本地无锁建段**：各线程在真正需要写入第 1 个模块或写满换段时，才由全局 `mimalloc` v3（`local_dynamic_tls`）原地 `Box::new(RawSegment::empty())` 按需分配（`RawSegment` / `Segment` 纯粹为 256 槽整页，`seg_id` 外置在 `MakeArena::seg_ids`，`live` 活跃期仅由本地 `TlsCursor::next_off` 跟踪，彻底消除 +8 B 跨档浪费；2 万模块仅 ~80 次分配，`< 0.1 ms`，分配线程 = 首写线程，NUMA/Cache 本地性最优）；小项目未触碰的预留逻辑段号 0 字节物理内存开销，`make` 末直接退回 `empty_segs` / `next_seg`；
- **并发 `make` 期 `spine` 全程只读（`&spine`）**：活跃段全部定址在 `MakeArena::segs` 中，不进入全局 `spine`；整个并发 `make` 期间 `spine: Box<[StealCell<Box<Segment<T>>>; 4096]>` 仅作共享不可变读（读未失效旧段零锁零原子零 `unsafe`）；
- **O(1) 换段与零伪共享**：首段 256 个模块零 atomic 争用；后续换段已自然错峰，每 256 个模块仅触发 1 次 `next_seg.fetch_add(1)`（或 Watch 回收空段 `pop`）+ `Box::new` + `next_idx.fetch_add(1)` + `OnceLock::set`（摊销 `< 0.5 ns/模块`）；不同 Tokio OS 线程写入的段天然物理隔离，零 `realloc`、零伪共享；
- **取消与异常安全**：若某模块在 `build` 期间报错、取消或 panic unwind，`OwnedNormalSlot::drop` 在 `!committed` 时自动清空自己那一槽（`*slot_ptr = None`，若仍在同线程尾槽则 LIFO 回退 `tls.next_off -= 1`）并从 `id_to_idx` 移除条目；若整轮 `make` 异常中止，待最后一个在途 `OwnedNormalSlot` drop 后，`MakeArena` 的 `OnceLock<Box<RawSegment>>` 自动析构释放全部段，零泄漏、零 UAF。

### 4.2 分片 Staging（高频细粒度产物无锁聚合）
模块构建产生的边、依赖、外部模块与文件统计不再每次争抢全局结构，全部写入按分片/任务归集的无锁/低争用 staging 缓冲（如分片 `Mutex<StagingShard>` 或 `Box<StagingShard>` 池）：
- `staged_edges: Vec<StagedEdge>`（源 `ModuleIdx`、依赖 ID、解析目标 `ModuleIdx`、连接元数据）
- `staged_dependencies: Vec<BoxDependency>`
- `staged_other_modules: Vec<(ModuleIdx, ModuleRef)>`（<5% 外部工厂模块，收尾时按需写入稀疏表 `other_modules`）
- `factorize_infos: Vec<(ModuleIdx, FactorizeInfo)>`
- `built_module_ids: Vec<ModuleIdx>`
- `file_counter_delta`（文件 / 目录 / 缺失依赖增量）

### 4.3 并发去重与 `id_to_idx`（`papaya` + `FxBuildHasher`，前置 `create_id` 避免重复构造）
- `ModuleIndexTable::id_to_idx` 直接采用 **`papaya::HashMap<ModuleIdentifier, ModuleIdx, rustc_hash::FxBuildHasher>`**：
  - `papaya` 全无锁并发读写与扩容，彻底消除 `DashMap` 分片锁竞争，在多核并发 `make` 中最大化查重与注册吞吐；
  - 配合 `rustc_hash::FxBuildHasher`（单周期乘法打散高低位，适配 `papaya` SwissTable 的 h1/h2 tag 分布），最大化查找速度与并行能力；
- 在 `create_module_class`（最新 `main` PR #18255）构造 `NormalModule` 之前先用 `NormalModule::create_identifier(&data, modifiers)` 计算 `id`：
  - 在无替换型 `nmf.hooks.module` 插件（仅 `DelegatedPlugin` / `LazyCompilationPlugin` 会替换 `*module`）且非纯副作用 `EsmImport` 边时，先以 `try_claim` 查 `id_to_idx` 去重——80–90% 重复依赖边当场早退（连 `NormalModule` 构造与 `SideEffectsFlagPlugin::nmf_module` 都省掉），仅胜出者访问 `TlsCursor` 原地构造 `BoxModule::Normal(OwnedNormalSlot)`，**0 `Box`、0 段空洞**；
  - 极少数替换/延迟边若落槽后被替换或判定 `Deferred`，`OwnedNormalSlot::drop` 清槽并做同线程 LIFO 尾槽回退；
  - 同步彻底移除 `ModuleBuildRegistry::claimed_modules`。

### 4.4 `make` 结束零拷贝冻结与延迟投影 `ModuleMeta`
当 `active_jobs` 归零、所有构建任务退出后，进入极薄收尾：
1. **单次 `Arc::try_unwrap(arena)` 冻结归还 `spine`**：
   - `Arc::try_unwrap(arena)` 成功即运行时强证明全进程已零在途 `OwnedNormalSlot`；
   - 遍历 `i in 0..arena.next_idx`：读取 `seg_id = *arena.seg_ids[i].get_mut() as usize`，对已分配的 `Some(raw_seg)`（写满段 + 已触碰的 Tokio OS 线程未满尾段）利用 `#[repr(transparent)]` 零拷贝转为 0-`unsafe` 的 `Box<Segment<NormalModule>>` 插回 `normal_modules.spine[seg_id] = StealCell::new(seg)`（2 万模块仅 ~80 次指针写入，`< 1 µs`），同时记录 `allocator.seg_live[seg_id]` 并将未满段记入 `allocator.partial_segs`；未触碰的预留逻辑段号（`None`）零内存浪费，直接回收进 `empty_segs`（或回退尾部 `next_seg`）；同时将少量 `staged_other_modules` 按需写入稀疏表 `other_modules`（纯 `NormalModule` 段在 `other_modules` 中 0 分配）；
   - 此后直到下一次 `rebuild`（`cutout` / `reset`），整个模块本体存储只读冻结；
2. **按本轮新增段单遍并行投影精确 `16 B` `ModuleMeta`**：
   - 遍历本轮新冻结的 `seg_id` 集合，Rayon 按段并行扫描 `normal_modules` / `other_modules`，从每个已冻结模块的 `build_result` 与本体单向投影构造 `16 B` `ModuleMeta`（`identifier` 8 B + `PackedBuildMeta` 4 B + `BuildInfoFlags` 2 B + `Option<FactoryMeta>` 1 B + `source_types_bits` 1 B）写入 `metas.spine[seg_id]`（2 万模块仅 316 KB，多核 `< 0.1 ms`；增量 Watch 仅投影新增段，微秒级）；
3. **并行压平构图与构建 CSR**：直接消费各 staging 分片，按 `ModuleIdx` 并行压平写入 `connections` / `dependencies` 并一次性无条件构建 `FrozenAdjacencyCsr`（节点出/入边按 `ModuleGraphConnectionId` 排序，确保下游 100% 确定性）；
4. **4 路并行归并 `FileCounter`**：直接合并各分片的 `file_counter_delta`，消除单线程更新文件监控表的开销；
5. **切入 `seal_mode`**：`SegmentAllocator` 记录 `make_end_seg` 并置 `seal_mode = true`，随后无缝交棒给 [seal-parallel-architecture.md](./seal-parallel-architecture.md)。

---

## 五、构建期 JS 回调安全与可见性边界

1. **`Owned` 零拷贝作用域守卫**：
   - 由于 `MakeArena::segs[i]` 中的 `Box<RawSegment<NormalModule>>` 定址后终身不搬迁，进入 `buildModule` / JS Loader / Parallel Worker / `succeedModule` 前，仅需将指向当前模块的 `ScopedModulePtr(NonNull<dyn Module>)` 装入 `Arc<RwLock<Option<ScopedModulePtr>>>`，通过 `ModuleBindingGuard::Owned` 暴露给 N-API（零拷贝、零 `NormalModule` 搬运）；
   - `.await` 结束（或 unwind）时 RAII 获取写锁将其置为 `None`，既保证在途 JS 调用（含 Parallel Worker 线程）完成后 Rust 才恢复 `&mut`，又杜绝逃逸闭包/`setTimeout` 在回调外篡改模块；
   - 同时携带 `fallback: ReadOnlyModuleGuard`，使 JS 插件缓存的 `Module` 对象在 `make` 结束冻结后的 `seal` / `processAssets` / `stats` 阶段无缝降级为只读访问。
2. **对外只读接口可见性**：
   - `make` 阶段 `build_module_graph_artifact` 由 `StealCell` 独占，且活跃段均在 `MakeArena` 中不进入全局 `spine`；
   - `module_by_idx` / `module_by_identifier` 只查已冻结发布到 `SegmentModuleStore::spine` 的段（对仍在构建中未发布的段天然返回 `None`），严格保持既有「可查到即已 build 完成」语义。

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
  3. `ModuleExecutor` 保持独立 `SharedModuleIndexTable` 与独立 `MakeArena::session_id`（与主编译 100% 隔离，各段按需分配，`MakeArena` 64 KB 固定数组开销可接受）；
  4. `ModuleToLazyMake`（lazy barrel 按需展开）改为轻量细粒度并发状态，且登记 barrel 时顺手缓存其 `resolve_options / context / layer`（避免同一轮 `make` 内跨任务 unlazy 需读取尚未冻结入 `spine` 的活跃段）。

---

## 七、Watch / Incremental Rebuild 闭环

增量重建包含 `cutout`（单线程删旧）→ `repair`（增量建新）两步：
1. **`cutout` 独占清理**：
   - 单线程持有 `&mut`，将失效模块在 `SegmentModuleStore`（`bodies` 与 `metas`）与 `module_graph_modules` 对应槽位 `slots[off].take()` 置为 `None` 并递减 `allocator.seg_live[seg_id] -= 1`，同步清理 `id_to_idx` 与全部按 `ModuleIdx` 索引的伴随 Artifact 中的条目；
   - 若 `allocator.seg_live[seg_id] == 0`（整段归零）：立即 `drop` 释放整段内存归还 OS、置空 `spine[seg_id]`、递增 `seg_generations[seg_id]` 并将 `seg_id` 压入 `empty_segs: Vec<u32>` 供下一轮 `MakeArena` 复用；
   - 若 `0 < allocator.seg_live[seg_id] < 256`（段内仍有存活旧模块）：保持 `Frozen` 只读留在 `spine`，记录进 `partial_segs: Vec<u32>`，**绝不压入 `empty_segs`**。
2. **`repair` 增量构建（区分并发路径与单线程小改动快路径）**：
   - **并发路径**：本轮新建独立 `Arc<MakeArena>`，各 Tokio OS 线程 `TlsCursor` **仅从 `empty_segs`（或 `next_seg`）领全空段**写入变更/新增模块，同时无锁只读 `spine` 中全部未失效的旧段——因为 `repair` 会立即读未变更父模块（`repair/mod.rs:43` → `process_dependencies.rs:50,92`）与 `lazy barrel`，而父模块常与被删文件同段，绝不可复用半满段导致并发读写冲突；`repair` 结束时仅对本轮新增段投影生成 `ModuleMeta`；
   - **单线程小改动快路径（可选）**：当 Watch 改动很小（如 `< 64` 模块）直接走单线程 `&mut` rebuild 时，无需新开 `MakeArena` 段，直接对 `partial_segs` 调用 `spine[seg_id].try_write()` 原地回填 `None` 空槽并同步更新对应槽的 `ModuleMeta`（连 1 个新段都不开），N-API `ReadOnlyModuleGuard` 通过 `identifier` 判等防槽级 ABA。
3. **长跑稀疏旧段防碎片整理**：
   - 并发路径下单次小改动至多新开 1 段（~80–96 KB）；若长跑 dev server 累积大量稀疏只读旧段（如 `partial_segs` 空闲率 `> 50%` 且 `> 32` 段），在单线程 `cutout` 间隙执行一次轻量段整理即可，常态零开销。
