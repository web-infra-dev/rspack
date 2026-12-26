# 独立替代/终态方案：`build_results` 独立拆表 + 静态公共头 `struct Module` + `enum ModuleKind`

> 本文档记录一套与现行主方案（[module-graph-data-structures.md](./module-graph-data-structures.md)「无 `enum` 三纯表：`metas` + `normal_modules` + 稀疏 `other_modules`」）并列的**独立替代/终态演进方案**（配套大重构分步落地与 Benchmark 执行手册见 **[module-static-enum-poc-plan.md](./module-static-enum-poc-plan.md)**）：
> 1. 将所有模块共用的构建产物 `ModuleBuildResult` 从模块结构体中彻底剥离，单独存为 **`build_results: SegmentVec<Arc<ModuleBuildResult>>`（`8 B/槽`，单段 `2 KB`）**；
> 2. 将剩余近乎 100% 静态的模块身份与类型数据统一收敛为**「静态公共头 `struct Module` + 静态分发枚举 `enum ModuleKind`」**（`modules: SegmentVec<Module>`），并给出两套方案经 `rustc` 实测的完整内存布局与硬件访存对比。

---

## 一、核心设计动机

1. **剥离 `ModuleBuildResultState` 的两态枚举税（`16 B → 8 B`）与缓存命中废分配**：
   - 现状 `ModuleBuildResultState`（`crates/rspack_core/src/module.rs:143-150`）定义为 `enum { Unbuilt(UniqueArc<ModuleBuildResult>), Built(Arc<ModuleBuildResult>) }`。`Arc` 本身仅 `8 B`，但为了承载 `make` 构建中的 `Unbuilt` 变体被迫膨胀为 **`16 B`**，导致冻结后的数万个模块在 Seal 期一直多背 `8 B` 判别位与对齐开销；
   - 同时现状 `NormalModule::new` 在调 `ModuleBuildCache::restore()` 之前就无条件 `UniqueArc::new(ModuleBuildResult::default())` 预分配整颗空结果，一旦持久化缓存命中又当场 `drop` 丢弃（2 万模块热启动白做 2 万次堆分配+释放）；
   - 拆成独立表后：`factorize` 阶段只构造纯静态 `Module`（**0 `ModuleBuildResult` 分配**）；持久化缓存命中直接将反序列化的 `Arc<ModuleBuildResult>` 写入 `build_results[idx]`，未命中才在 `build()` 任务栈上创建独占 `UniqueArc<ModuleBuildResult>` 并在完成时 `into_arc()` 入表。
2. **模块身份与构建产物生命周期彻底正交**：
   - 全仓 15 种 `Module` 实现中，`build()` 几乎只写 `ModuleBuildResult`（`source`、`dependencies_block`、`build_info`、`build_meta`、`diagnostics`）；拆离 `build_result` 后，`Module` 从 `factorize` 结束起即为静态只读 IR 节点。
3. **`rspack_core` 内置核心模块彻底去 `dyn Module` 虚表与 `Arc`**：
   - `Normal`、`Concatenated`、`External`、`Context`、`Raw`、`Self` 6 种内置模块均位于 `rspack_core` 内（覆盖常规生产构建 **99.9%+** 的模块），可直接收敛为 `enum ModuleKind` 静态枚举变体，用 `match` 静态分发取代 vtable 虚调用。

---

## 二、核心数据结构设计

### 2.1 三表 `SegmentModuleStore`（`metas` + `modules` + `build_results`）

```rust
pub struct SegmentModuleStore {
  /// 1. Seal 图遍历热元数据表：16 B/槽，单段 4 KB = x86 1 页（与主方案完全一致）
  pub metas: SegmentVec<ModuleMeta>,
  /// 2. 统一静态模块表：加 `#[repr(align(64))]` 后精确 128 B/槽（整 2 条硬件 Cache Line，单段 32 KB = Apple 2 页 / x86 8 页）
  pub modules: SegmentVec<Module>,
  /// 3. 独立构建产物表：8 B/槽（Option<Arc<ModuleBuildResult>> == 8 B），单段仅 2 KB（2 万模块全表仅 ~160 KB，常驻 L2 Cache）！
  ///    与 ModuleBuildCache 零拷贝共享同一个 Arc<ModuleBuildResult>
  pub build_results: SegmentVec<Arc<ModuleBuildResult>>,
}
```

### 2.2 静态公共头 `struct Module`（`#[repr(align(64))]` 精确 `128 B`）与 `enum ModuleKind`

> **关键对齐技巧**：自然布局下 `Module` 为 `120 B`（单段 `30 KB` 在 `mimalloc` 页分配器中本就会向上取整到 `32 KB` 物理块，且 `120 B` 会导致 87.5% 元素跨 Cache Line）。直接加上 **`#[repr(align(64))]`** 后，`rustc` 实测 **`size_of::<Module>() == size_of::<Option<Module>>() == 128 B`**：**物理内存相对 `120 B` 0 字节增加（同为 `32 KB/段`），同时彻底消除跨 Cache Line、恢复 `offset << 7` 单指令移位寻址，还白得 15 B 内联扩展余量！**

```rust
/// 全图统一的静态模块节点（`rustc` 实测：`size_of::<Module>() == size_of::<Option<Module>>() == 128 B`，严格对齐硬件 64 B Cache Line 边界）
#[repr(align(64))]
pub struct Module {
  pub id: ModuleIdentifier,               // 8 B (Ustr, NonNull niche)
  pub layer: Option<Atom>,                // 8 B (ModuleLayer = Atom)
  pub factory_meta: Option<FactoryMeta>,  // 1 B (静态 Copy，含 252 个 niche 位)
  pub kind: ModuleKind,                   // 96 B (88 B NormalModuleData + 1 B tag + 7 B pad；结构体尾部还剩 15 B 免费标量余量)
}

pub enum ModuleKind {
  /// 95%+ 热路径：唯一直接 inline 的变体（88 B），0 Box、0 Arc、0 vtable
  Normal(NormalModuleData),

  // --- rspack_core 内置的其余 5 种核心模块：全部套 Box（8 B），严禁直接 inline 大结构体撑爆 Normal 槽位 ---
  Concatenated(Box<ConcatenatedModuleData>),
  External(Box<ExternalModuleData>),
  Context(Box<ContextModuleData>), // ContextModuleOptions > 300 B，必须 Box！
  Raw(Box<RawModuleData>),
  SelfModule(Box<SelfModuleData>),

  // --- 下游独立插件 crate（MF 5 种 / DLL 2 种 / RSC / ExtractCss / LazyCompilation）的解耦扩展口 ---
  /// 避免 rspack_core 反向依赖下游插件 crate 造成循环依赖
  Plugin(Box<dyn PluginModule>), // 16 B
}

/// 剥离公共头（id / layer / factory_meta）与 build_result 后的纯 NormalModule 独有字段（精确 88 B）
pub struct NormalModuleData {
  pub context: Context,                                 // 0..8   (8 B, Atom)
  pub request: Option<ThinStr>,                         // 8..16  (8 B, triomphe::ThinArc<(), u8>)
  pub user_request: Option<ThinStr>,                    // 16..24 (8 B)
  pub raw_request: Atom,                                // 24..32 (8 B)
  pub resource_data: Arc<ResourceData>,                 // 32..40 (8 B)
  pub match_resource: Option<Box<ResourceData>>,        // 40..48 (8 B)
  pub effect: Arc<ResolvedModuleEffect>,                // 48..56 (8 B, 含去重 module_type / rule_options / loaders / effect_indices)
  pub extra: OnceBox<NormalModuleExtra>,                // 56..64 (8 B, asset_filename_override)
  pub parser_and_generator: Box<dyn ParserAndGenerator>,// 64..80 (16 B)
  pub cached_source_sizes: [AtomicU32; 2],              // 80..88 (8 B, align 4)
}
```

### 2.3 跨函数访问契约：16 B 寄存器双指针视图 `ModuleView<'a>`

由于 `Module` 本体不再内嵌 `build_result`，现有全仓通过 `&dyn Module` 直接调用 `.build_info()` / `.build_meta()` / `.get_dependencies()` / `.diagnostics()` 的调用点，统一迁移为接收 **16 B 轻量寄存器视图 `ModuleView<'a>`**（与原 `&dyn Module` 胖指针同为 16 B，直接通过 `rax + rdx` / `x0 + x1` 两个寄存器传参，0 栈/堆分配开销）：

```rust
#[derive(Clone, Copy)]
pub struct ModuleView<'a> {
  pub idx: ModuleIdx,
  pub module: &'a Module,
  /// 若大部分方法不需 idx，可精简为纯双指针 { module: &'a Module, build_result: &'a ModuleBuildResult }（精确 16 B）
  pub build_result: &'a ModuleBuildResult,
}
```

在 `ModuleView<'a>` 上同名提供 `.identifier()`、`.module_type()`、`.build_info()`、`.build_meta()`、`.get_dependencies()`、`.get_blocks()`、`.diagnostics()`、`.as_normal()`，并将构建签名由 `Module::build(self: Box<Self>) -> Result<BoxModule>` 升级为纯输出式 `Module::build(&self, ctx: &BuildContext, out: &mut ModuleBuildResult) -> Result<()>`（仅 N-API `beforeLoaders` 修改 `match_resource` 保留构建前 `&mut NormalModuleData` 钩子）。

---

## 三、两套方案的内存布局与访存深度对比（`rustc` 实测）

为方便对照决策，下面将：
- **方案一（现行主方案）**：[module-graph-data-structures.md](./module-graph-data-structures.md) —— 去 `enum` 三纯表（`metas` `16 B` + `normal_modules` `128 B` 内含 `build_result` + 稀疏 `other_modules` `8 B`）
- **方案二（本独立方案）** —— `build_results` 独立表（`metas` `16 B` + `modules` `120 B / 对齐 128 B` + `build_results` `8 B`）

在同一基准下做逐字节与硬件访存对比。

### 3.1 单模块字节布局对比表

| 维度 | 方案一：无 `enum` 三纯表（`build_result` 内联） | 方案二：`build_results` 独立表 + `#[repr(align(64))] struct Module` |
| --- | --- | --- |
| **表 1：热元数据 `metas`** | `Option<ModuleMeta>` = **`16 B`**（`4 KB/段`，`offset << 4`，4 个/Line） | `Option<ModuleMeta>` = **`16 B`**（`4 KB/段`，完全相同） |
| **表 2：主模块表** | `Option<NormalModule>` = **`128 B`**（`32 KB/段`，`offset << 7`，2 Lines/模块，0% 跨行） | `Option<Module>`（`#[repr(align(64))]`）= **`128 B`**（`32 KB/段`，`offset << 7`，**硬件 64 B Cache Line 边界严格对齐，0% 跨行，自带 15 B 标量扩展余量**） |
| **表 3：第三张表** | 稀疏 `other_modules: SegmentVec<ModuleRef>` = **`8 B/槽`**（`2 KB/段`，纯 `Normal` 段不分配） | 全量 `build_results: SegmentVec<Arc<ModuleBuildResult>>` = **`8 B/槽`**（`2 KB/段`，**2 万模块全表仅 `~160 KB`，100% 常驻 L2 Cache**） |
| **单段（256 个 `NormalModule`）物理页占用** | `4 KB + 32 KB` = **`36 KB`** | `4 KB + 32 KB + 2 KB` = **`38 KB`**（全为 2 的幂次整档，**0 B 内部碎片**，2 万模块仅多 `160 KB` 指针表） |
| **Seal 期单个 `ConcatenatedModule` 占表开销** | `metas(16 B) + other_modules(8 B)` = **`24 B/槽`**（外加堆上 `Arc<ConcatenatedModule>`） | `metas(16 B) + modules(128 B) + build_results(8 B)` = **`152 B/槽`**（3,000 个多 ~384 KB，但公共头 `id/layer/factory_meta` 直接内联免追指针） |

---

### 3.2 为什么方案二的内存局部性实际更优？（核心洞察）

只要在持久化缓存架构未改前 `ModuleBuildResult` 仍需通过 **`Arc<ModuleBuildResult>`** 共享，**无论是内联在 `NormalModule` 里还是放在独立 `build_results` 表里，访问 `ModuleBuildResult` 本体都必然经历一次独立的堆指针解引用**——内联 `Arc` 并没有带来真正的“数据紧邻”局部性；相反，把 `build_results` 拆成独立紧致数组后，**方案二在三类真实访存模式下局部性全面占优**：

| 评估场景 | 方案一表现 | 方案二表现 | 胜出方 |
| --- | --- | --- | --- |
| **Cache Line 对齐与单指令移位寻址** | `16 B`（`<< 4`）、`128 B`（`<< 7`）、`8 B`（`<< 3`），0% 跨行 | 加 `#[repr(align(64))]` 后同样为 **`16 B`（`<< 4`）、`128 B`（`<< 7`）、`8 B`（`<< 3`）**，且硬件 64 B 边界强制对齐，0% 跨行 | **打平** |
| **同时读模块属性 + `build_info`（如 `CodeGeneration`）** | 读 `NormalModule` 顺带拿到 `Arc` 指针，再追一次堆上 `ModuleBuildResult` | `build_results` 全表 2 万模块仅 **`160 KB`（常驻 L1/L2 Cache）**，`build_results[idx]` 几乎恒为 L1/L2 命中（~1 ns，不触发 DRAM Miss），实际延迟无差别 | **打平** |
| **只看 `build_result` 不读 `Module`（如 `store_pending` 写缓存、`CreateModuleAssets`、收集全图 `diagnostics`、只读 `ModuleMeta + source/deps`）** | 被迫跨 `128 B` 步长扫 `32 KB` 的 `NormalModule` 段（1 条 Cache Line 仅 0.5 个模块，把冷路径串拉进 Cache） | 直接顺序流式扫 `2 KB/段` 的 `build_results` 指针表（**1 条 Cache Line 装 8 个 `Arc`，Cache 利用率高 16 倍**），完全不触碰、不污染 `modules` 表 | **方案二大胜** |
| **只看 `Module` 身份/路径不读 `build_result`（如 `ModuleIds`、`SplitChunks`、`Devtool`、Watch 父模块查询）** | `128 B` 内混着 `16 B` 的 `ModuleBuildResultState` | `Module` 纯粹只含静态身份与规则字段（且多出 15 B 免费空间可继续内联热标量），读写职责彻底隔离 | **方案二胜** |
| **含 `Concatenated` / `External` / `Context` 的混合图访问** | 遇到非 `Normal` 模块需跳 `other_modules` 表 → 追 `Arc<dyn Module>` 堆指针 → vtable 间接调用（易触发分支预测失败） | 全图所有模块的公共头（`id` / `layer` / `factory_meta` / `kind`）**同处连续 `modules` 段原地直读**，6 种内置模块全静态 `match`，**0 跳表、0 `Arc`、0 vtable** | **方案二大胜** |
| **持久化缓存 `restore()` 命中路径** | 需额外加 `Empty` 变体避免空 `UniqueArc` 白分配 | 天然 **0 废堆分配**，构造 `Module` 时完全不碰 `ModuleBuildResult` | **方案二胜** |
| **跨 Crate 改造面与渐进落地成本** | **外部 20+ 个插件 crate 与 `trait Module` 签名 0 破坏**，几百处 `.build_info()` 免改 | **唯一真正代价**：需将全仓 20+ 个 crate 中几百处 `&dyn Module` 签名重构为 `ModuleView<'a>`，并改造 15 个模块的 `build()` 签名 | **方案一胜（仅工程成本）** |

---

## 四、选型与演进结论

1. **硬件局部性与架构设计上：方案二确实全面优于或持平方案一**：
   - 给 `struct Module` 加上 `#[repr(align(64))]` 后，方案二同样拥有完美的 `16 B / 128 B / 8 B` 全 2 幂次移位寻址与 0% 跨 Cache Line 对齐（且物理页与 `120 B` 一样都是 `32 KB/段`）；
   - 由于 `build_result` 现阶段无论如何都是 `Arc` 堆间接指针，单拆一张仅 `160 KB`（2 万模块常驻 L2）的 `build_results` 紧凑指针表几乎**零额外寻址代价**，却换来了**纯产物扫描 16 倍缓存密度、混合模块零跳表去 vtable、以及 `Module` 构建后 100% 静态不可变**。
2. **两套方案真正的差异只剩「跨 Crate 签名迁移工程量」**：
   - 如果希望**低风险小步快跑**（先不触动 20+ 个插件 crate 的 `&dyn Module` 签名）：先按方案一完成扁平化与 Make/Seal 并发；
   - 如果愿意**一步到位做彻底的 `ModuleView<'a>` 签名重构**（或作为紧随其后的收口重构）：直接采用本方案（方案二）是局部性与架构纯度都更高的形态。
