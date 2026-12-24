# 拆除阶段硬屏障的公开 API 裁撤清单与流式插件替代模型

> 本文档对应 [streaming-pipeline-architecture.md](./streaming-pipeline-architecture.md)，对照 Rspack 源码（`packages/rspack/src/Compiler.ts`、`packages/rspack/src/Compilation.ts`、`packages/rspack/src/loader-runner/index.ts`、`crates/rspack_core/src/compilation/mod.rs`、`crates/rspack_core/src/compiler/mod.rs`），系统梳理**拆除 3 道 Webpack 阶段硬屏障必须删除的公开 API**，以及删除后的**流式插件扩展模型**。
>
> 配套文档：
> - 核心数据结构与内存布局：[module-graph-data-structures.md](./module-graph-data-structures.md)
> - Make 阶段并发架构：[make-parallel-architecture.md](./make-parallel-architecture.md)
> - Seal 阶段并发架构（兼容 Webpack）：[seal-parallel-architecture.md](./seal-parallel-architecture.md)
> - 去 Webpack 硬隔离的流式流水线架构：[streaming-pipeline-architecture.md](./streaming-pipeline-architecture.md)
> - 总执行方案与 Benchmark：[module-graph-flat-plan.md](./module-graph-flat-plan.md)

---

## 一、核心结论：75–80% 是 Hook，20–25% 是全局可变对象 API 与配置语义

拆除阶段硬屏障时，**主体（约 75–80%）确实是全图/全量资产级别的同步生命周期 Hook**；但另外 **20–25% 是与这些屏障强绑定的全局可变对象 API、Loader 后门和配置语义**（最典型的是 `[fullhash]`、`compilation.assets`、`loaderContext._compilation`）。

**如果只删 Hook 不删这 20–25% 的非 Hook API，硬屏障依然无法真正消除**：
- 只要保留 `[fullhash]`，哪怕第 1 个异步 Chunk 也必须等全图所有 Chunk 渲染完毕才能确定文件名；
- 只要保留 `compilation.assets` / `getAssetBuffer()`，所有 Chunk 的源码缓冲就无法在写盘后立即释放；
- 只要保留 `loaderContext._compilation` / `addInclude()` / `rebuildModule()`，Make 阶段就无法保证叶→根拓扑流单调推进。

---

## 二、按被拆除的 3 道硬屏障逐项裁撤清单

### 2.1 拆除屏障 A：打通「Make ∥ 自底向上全图分析」

此屏障要求“所有模块全部构建完、进入全局静止点后，才能启动导出/异步/副作用分析与 Barrel 跳边”。

| 类别 | 必须删除的公开 API | 源码落点 | 为什么会锁死流水线 |
| --- | --- | --- | --- |
| **Hook** | `compiler.hooks.finishMake` | `packages/rspack/src/Compiler.ts:127`<br>`crates/rspack_core/src/compiler/mod.rs:46` | 允许在所有模块建完后再追加/改写模块图，阻止 Make 期边建边流式分析 |
| **Hook** | `compilation.hooks.finishModules` | `packages/rspack/src/Compilation.ts:306`<br>`crates/rspack_core/src/compilation/mod.rs:103` | 向插件传入全量 `Iterable<Module>` 并在分析前/后任意读写模块状态 |
| **Hook** | `compilation.hooks.seal` | `packages/rspack/src/Compilation.ts:333`<br>`crates/rspack_core/src/compilation/mod.rs:104` | Make 与分析之间的显式全局静止点钩子 |
| **Hook** | `compilation.hooks.optimizeDependencies` | `crates/rspack_core/src/compilation/mod.rs:112`（Rust） | 允许外部插件在 Make 后整体改写依赖边 |
| **Hook** | `compilation.hooks.needAdditionalPass`<br>`compiler.hooks.additionalPass` | `packages/rspack/src/Compilation.ts:335`<br>`packages/rspack/src/Compiler.ts:129` | 允许整轮打包结束后打回重跑整条管线 |
| **非 Hook API** | `compilation.addInclude()`<br>`compilation.addEntry()` | `packages/rspack/src/Compilation.ts:1091,1099` | 允许在编译中途任意时机往图里动态注入新入口与子图（须收敛为启动前声明入口或 resolve 阶段声明依赖） |
| **非 Hook API** | `compilation.rebuildModule()` | `packages/rspack/src/Compilation.ts:1076` | 允许在分析或构建中途打断并重编单模块，破坏叶→根拓扑流单调性 |
| **非 Hook API** | `loaderContext._compilation`<br>`loaderContext._compiler`<br>`loaderContext._module` | `packages/rspack/src/loader-runner/index.ts:171-173` | Loader 直接逃逸访问/篡改全局 `Compilation` 状态（仅保留声明式 `addDependency`、`emitFile` 等单模块上下文能力） |

---

### 2.2 拆除屏障 B：将 `CodeGeneration` 前移进 Make（`.o` 可重定位预生成）

此屏障要求“等 Chunk 划分、模块 ID、Tree Runtime 全部定型后，再统一对所有模块执行代码生成”。

| 类别 | 必须删除的公开 API | 源码落点 | 为什么会锁死流水线 |
| --- | --- | --- | --- |
| **Hook** | `compilation.hooks.optimizeModules`<br>`compilation.hooks.afterOptimizeModules` | `packages/rspack/src/Compilation.ts:296-297` | 向插件暴露全量 `Iterable<Module>`，允许在 Make 后任意删改模块 |
| **Hook** | `compilation.hooks.optimizeTree` | `packages/rspack/src/Compilation.ts:298` | 传入全量 `(Iterable<Chunk>, Iterable<Module>)`，允许在分组后再任意重排模块与 Chunk |
| **Hook** | `compilation.hooks.optimizeChunkModules` | `packages/rspack/src/Compilation.ts:301` | 允许在 Chunk 定型后替换/合并任意模块（含自定义 `concatenationScope`） |
| **Hook** | `compilation.hooks.beforeModuleIds`<br>`compilation.hooks.reviveModules`<br>`compilation.hooks.moduleIds`<br>`compilation.hooks.recordModules` | `packages/rspack/src/Compilation.ts:305`<br>`crates/rspack_core/src/compilation/mod.rs:118-121` | 强迫全图模块就绪后才能统一分配 Module ID；`.o` 预生成要求 ID 由路径/内容哈希本地确定性生成，不跑全图 JS 钩子 |
| **Hook** | `compilation.hooks.optimizeCodeGeneration`<br>`compilation.hooks.afterCodeGeneration` | `crates/rspack_core/src/compilation/mod.rs:132-133`（Rust） | 要求全量模块 Codegen 前后停顿并允许跨模块读/改生成代码 |
| **Hook** | `compilation.hooks.additionalModuleRuntimeRequirements`<br>`compilation.hooks.runtimeRequirementInModule` | `crates/rspack_core/src/compilation/mod.rs:124-125`（Rust） | 跨模块动态迭代追加单模块 Runtime 需求；改为 `.o` 阶段静态记录位图 |
| **Hook** | `compilation.hooks.additionalTreeRuntimeRequirements`<br>`compilation.hooks.runtimeRequirementInTree`<br>`compilation.hooks.runtimeModule` | `packages/rspack/src/Compilation.ts:326-332` | 允许插件在全树阶段动态注入任意自定义 `RuntimeModule` JS 代码，强迫等全树完成再做 Codegen/Hash |
| **Hook** | `RuntimePlugin.getCompilationHooks().{createScript, createLink, linkPreload, linkPrefetch}` | `packages/rspack/src/builtin-plugin/RuntimePlugin.ts:15-20` | 耦合 `Chunk` + 全量 `Compilation` 的运行时代码拼接（若保留须降级为无状态纯函数配置） |
| **非 Hook API** | `compilation.codeGenerationResults` | `packages/rspack/src/Compilation.ts:624` | 暴露全量模块 Codegen 中间产物表，阻止单模块 `.o` 直接流式 patch |
| **非 Hook API** | `compilation.addRuntimeModule(chunk, runtimeModule)` | `packages/rspack/src/Compilation.ts:1083` | 允许插件往任意 Chunk 动态塞入自定义运行时模块 |
| **非 Hook API** | `compilation.dependencyTemplates` / 可插拔 `DependencyTemplate` | `crates/rspack_core/src/compilation/mod.rs:212` | 基于全图 `ReplaceSource` 延迟打补丁的模型，须由 `.o` 重定位表取代 |
| **非 Hook API** | `compilation.modules` / `builtModules` / `chunks` / `moduleGraph` / `chunkGraph` 的**跨阶段随机访问** | `packages/rspack/src/Compilation.ts:510,590-607` | 插件在任意阶段假设整图和所有对象全量常驻且可遍历，破坏流式分片与及时释放 |

---

### 2.3 拆除屏障 C：打通 Per-Chunk 流式管线（`Link → Minify → ContentHash → 写盘即释放`）

**这是 Webpack 生态中最重、对并发度与峰值 RSS 杀伤力最大的一组公开 API。**

| 类别 | 必须删除的公开 API | 源码落点 | 为什么会锁死流水线 |
| --- | --- | --- | --- |
| **Hook** | **`compilation.hooks.processAssets`**（含全部 16 个 `PROCESS_ASSETS_STAGE_*`） | `packages/rspack/src/Compilation.ts:291,1233-1248` | **头号全局资产屏障**：强迫所有 Chunk 的未压缩代码、Minify 产物、SourceMap 同时驻留内存，按全局 Stage 依次排队串行遍历 |
| **Hook** | `compilation.hooks.additionalAssets`<br>`compilation.hooks.afterProcessAssets` | `packages/rspack/src/Compilation.ts:292,295` | 依赖全量资产在内存中就绪后统一增补或审视 |
| **Hook** | `compilation.hooks.afterSeal`<br>`compiler.hooks.afterCompile` | `packages/rspack/src/Compilation.ts:334`<br>`packages/rspack/src/Compiler.ts:126` | 要求在写盘前全量资产完整驻留于 `compilation` 中 |
| **Hook** | **`compiler.hooks.shouldEmit`** | `packages/rspack/src/Compiler.ts:101` | 要求等**全部**产物产出完才能决定“是否写盘”，直接把所有磁盘写 I/O 卡死在最后一个 Chunk 之后 |
| **Hook** | **`compiler.hooks.emit`** | `packages/rspack/src/Compiler.ts:116` | 写盘前最后一刻仍允许插件读/改/删/重命名任意文件，彻底阻断“算完一个 Chunk 立刻写盘” |
| **Hook** | `compilation.hooks.chunkHash`<br>`JavascriptModulesPlugin.getCompilationHooks().chunkHash`<br>`compilation.hooks.contentHash` | `packages/rspack/src/Compilation.ts:307`<br>`packages/rspack/src/builtin-plugin/JavascriptModulesPlugin.ts:10`<br>`crates/rspack_core/src/compilation/mod.rs:135` | 压缩前基于未最终化代码算“预估 hash”，导致必须额外引入二遍重算 |
| **Hook** | `RealContentHashPlugin.getCompilationHooks().updateHash` | `packages/rspack/src/builtin-plugin/RealContentHashPlugin.ts:15` | 改为「先 Minify 再单遍算真实 ContentHash」后，整套二遍替换 hash 机制彻底淘汰 |
| **Hook** | `compilation.hooks.chunkAsset`<br>`compilation.hooks.renderManifest` | `packages/rspack/src/Compilation.ts:308`<br>`crates/rspack_core/src/compilation/mod.rs:138` | 与全量 `CreateChunkAssetsPass` 强绑定，改为 Per-Chunk 流式事件 |
| **非 Hook API** | **`compilation.assets`**（`Record<string, Source>` Proxy） | `packages/rspack/src/Compilation.ts:535,628` | 允许任意 `Object.keys` / 读取 / 覆写 / 删除全部资产源码，强迫所有文件内容常驻内存 |
| **非 Hook API** | **`compilation.getAssets()`**<br>**`compilation.getAsset(name)`**<br>**`compilation.getAssetBuffer(name)`** | `packages/rspack/src/Compilation.ts:782-799` | 假设已产出的所有文件内容随时可从内存读回；流式写盘即 `drop` 后无法满足 |
| **非 Hook API** | **`compilation.emitAsset()`**<br>**`compilation.updateAsset()`**<br>**`compilation.deleteAsset()`**<br>**`compilation.renameAsset()`** | `packages/rspack/src/Compilation.ts:739-777` | 允许跨 Chunk 任意改名或修改别的文件，阻断写盘即释放 |
| **配置/语义 API** | **`compilation.hash` / `compilation.fullHash`**<br>以及模板占位符 **`[fullhash]` / `[hash]`** | `packages/rspack/src/Compilation.ts:524-530`<br>`crates/rspack_core/src/compilation/create_hash/mod.rs:43` | **致命的全局耦合**：只要任意文件名或内容引用 `[fullhash]`，就必须等全部 Chunk 算完才能确定第 1 个 Chunk 的文件名，直接锁死流式写盘；须仅保留单 Chunk 的 `[contenthash]` |
| **非 Hook API** | `Stats` 中暴露实时 `compilation.assets` 源码（如 `source: true` 或 `stats.compilation.assets`） | `packages/rspack/src/Compilation.ts:255,1035` | 阻止写盘后立即释放源码 buffer；改为流式收集不可变轻量 `BuildManifest` |
| **非 Hook API** | `compilation.createChildCompiler()` | `packages/rspack/src/Compilation.ts:1039` | 允许在 `make` / `processAssets` 任意阶段递归拉起共享父级生命周期的子编译器，破坏流式边界 |

---

## 三、删完之后如何提供扩展能力？（流式插件 API 替代模型）

砍掉上述全局屏障 API 并不是放弃扩展性，而是将插件契约从 **“随时暂停全图、任意读写全局 `Compilation`”** 升级为 **“受限作用域 + 流式数据管线”**（更接近 Rollup/Rolldown/Vite 的清晰边界，但底层具备多线程 Rust `.o` 链接与流式写盘能力）：

| 阶段 | 保留 / 新增的流式公开 API | 作用域与并发保证 | 典型生态插件承接方式 |
| --- | --- | --- | --- |
| **Wave 1（单模块流）** | `resolveId` / `load` / `transform`<br>（无副作用纯函数 Loader、只读 `onModuleBuilt`） | **单模块隔离**，不暴露全局 `compilation` 句柄，100% 并发安全 | Babel/SWC/CSS/Vue/Svelte 转换、路径别名、虚拟模块 |
| **Sync Core（声明式规则）** | 声明式 `splitChunks` / `manualChunks(moduleMeta) -> group`<br>静态 `entry` / `external` 配置 | **纯函数/声明式**，在纯整数图核内极速执行，不暴露可变图对象 | 拆 vendor 包、路由分包、微前端 external |
| **Wave 2（Per-Chunk 流）** | `renderChunk(code, chunkMeta)`<br>`onAssetEmitted(record)` | **单 Chunk 隔离**，每个 Chunk 独立流式经过 `Link → renderChunk → Minify → ContentHash → 写盘 → 释放内存` | Banner 注入、Chunk 级自定义压缩/后处理、CDN 边产出边上传 |
| **Finalize（轻量收尾）** | `finalizeBundle(manifest: BuildManifest)`<br>`done(manifest)` | 此时 50 MB+ 业务 JS/CSS 源码已全部写盘并释放，只传 **~50 KB 的 `BuildManifest`**（entrypoint、最终带真实 `contenthash` 的文件名、依赖边、大小、SRI 摘要） | `HtmlPlugin`（生成 `index.html`）、`ManifestPlugin`（生成 `asset-manifest.json`）、Bundle Analyzer 元数据报告 |

> **关键洞察**：现实中约 90% 依赖 `processAssets` 的插件（HTML 注入、Asset Manifest、SRI、产物体积统计）**根本不需要全部 Chunk 的源码字节常驻内存**，只需要一份 ~50 KB 的轻量 `BuildManifest`；剩下约 10% 真正修改产物字节的插件（Banner、自定义 Minifier、SourceMap 处理）本质上是**单 Chunk 无状态变换**，迁移到 `renderChunk` / `onAssetEmitted` 流式执行反而更快、更省内存。
