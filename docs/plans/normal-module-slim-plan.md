# `ResolvedModuleEffect`：规则级去重合并方案（可独立合入 `main`）

> 本文档聚焦一项可完全独立提 PR 合入 `main` 的单点优化：**将 `NormalModule` 中同源于 `module.rules` 匹配的 5 个只读字段（`module_type`、`effect_indices`、`loaders`、`loader_metadata`、`extract_source_map`）合并并去重为单个 `Arc<ResolvedModuleEffect>`（104 B → 8 B，净省 96 B/模块）**，100% 保持公开 Rust / JS (N-API) API 与 Watch 增量语义不变。

---

## 一、现状问题（源码落点）

1. **88 B 字段逐模块重复存储**：
   - `crates/rspack_core/src/normal_module.rs:107-116` 中，每个 `NormalModule` 各自持有 `effect_indices: SmallVec<[usize; 4]>`（40 B）+ `loaders: Vec<BoxLoader>`（24 B）+ `loader_metadata: Option<LoaderMetadataList>`（16 B）+ `extract_source_map: Option<bool>`（1 B + 7 B 对齐）= **88 B** 及独立的 `Vec`/`Box<[]>` 堆块；
   - 全仓构造后 **0 处修改**这 4 个字段，且 2 万个模块命中 `module.rules` 产生的实际组合通常只有十几种。
2. **`effect_indices` 残留导致每模块多查 3 次 `FxDashMap`**：
   - `NormalModule` 读 `self.effect_indices` 仅有 3 处（`normal_module.rs:283,293,745`：`get_parser_options`、`get_generator_options`、`get_resolve_options`），每次调用都要去 `ModuleRuleOptionsStore` 的 `FxDashMap`（`options/module_rule_options.rs:23`）重新哈希查表；
   - 而 `normal_module_factory.rs:570` 在构造 `NormalModule` 前**其实已经调用 `get_rule_options(&effect_indices, resolved_module_type)` 拿到了去重好的 `Arc<ModuleRuleOptions>`**，却未存入 `NormalModule`（早年是为了 `NormalModule` 持久化序列化；如今持久化缓存仅序列化 `ModuleBuildResult`，`NormalModule` 已非 `#[cacheable]`）。
3. **每次 `build()` 重复克隆堆数组**：
   - `normal_module.rs:462-463` 调用 `run_loaders()` 时每次都执行 `self.loaders.clone()` 与 `self.loader_metadata.clone()`，每个模块构建多出 2 次临时堆分配。

---

## 二、改造设计

### 2.1 `ResolvedModuleEffect` 与 `NormalModule` 字段收口（104 B → 8 B）

在 `crates/rspack_core/src/normal_module.rs` 新增共享结构：

```rust
#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
#[derive(Debug)]
pub struct ResolvedModuleEffect {
  /// 模块最终解析类型（全仓构造后 0 处修改，且本来就是规则缓存 Key 的一部分，顺手省去 NormalModule 顶层 16 B）
  pub module_type: ModuleType,
  /// 保留原始匹配规则下标（全图仅十几个共享实例，NormalModule 侧 0 B 增量）：
  /// 供 portable cache（PR #17059）`LazyCompilationDependency` 记录 `issuer_effect_indices` 按索引还原 `Resolve`，避免序列化 `Arc<Resolve>`
  pub effect_indices: ModuleRuleEffectIndices,
  /// 已在 ModuleOptions::options_store 按 (effect_indices, module_type) 去重的选项
  /// 内含 resolve / parser / generator 三个 Option<Arc<_>>
  #[cfg_attr(allocative, allocative(skip))]
  pub rule_options: Arc<ModuleRuleOptions>,
  #[cfg_attr(allocative, allocative(skip))]
  pub loaders: Box<[BoxLoader]>,
  #[cfg_attr(allocative, allocative(skip))]
  pub loader_metadata: Option<LoaderMetadataList>,
  pub extract_source_map: Option<bool>,
}
```

`NormalModule` 侧改动：
- 删除 `module_type`（16 B）、`effect_indices`（40 B）、`loaders`（24 B）、`loader_metadata`（16 B）、`extract_source_map`（8 B），替换为单个 **`effect: Arc<ResolvedModuleEffect>`（8 B，每模块净省 96 B）**；
- **零 `DashMap` 直读选项**：
  - `get_parser_options` → `self.effect.rule_options.parser.clone()`
  - `get_generator_options` → `self.effect.rule_options.generator.clone()`
  - `get_resolve_options` → `self.effect.rule_options.resolve.clone()`
- **公开 API 与 Portable Cache 100% 兼容**：
  - `module_type(&self) -> &ModuleType` 直接返回 `&self.effect.module_type`；
  - `effect_indices(&self) -> &ModuleRuleEffectIndices` 直接返回 `&self.effect.effect_indices`（无缝兼容 PR #17059 `LazyCompilationDependency` 透传 `issuer_effect_indices`）；
  - `loaders(&self) -> &[BoxLoader]` 直接返回 `&self.effect.loaders`（N-API `normalModule.loaders` 全生命周期正常读取）；
  - `has_parallel_js_loaders(&self)` 直接读 `self.effect.loaders` 与 `self.effect.loader_metadata.as_deref()`。

---

### 2.2 `NormalModuleFactory` 规则级去重缓存

在 `crates/rspack_core/src/normal_module_factory.rs`（`NormalModuleFactory` 按次 `Compilation` 新建，见 `compiler/mod.rs:699`，跨 Watch rebuild 天然自动清空）新增：

```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RuleEffectCacheKey {
  effect_indices: ModuleRuleEffectIndices,
  module_type: ModuleType,
  no_auto_loaders: bool,
  no_pre_auto_loaders: bool,
  no_pre_post_auto_loaders: bool,
}

#[derive(Clone)]
struct CachedRuleEffect {
  effect: Arc<ResolvedModuleEffect>,
  /// 用于无 inline loader 时快速拼接 request（空或 "{loader1}!{loader2}!"）
  request_prefix: Box<str>,
  /// 保全 JsLoaderRspackPlugin::resolve_loader 写入的 Watch 依赖路径（js_loader/resolver.rs:109-115）
  file_dependencies: Arc<[ArcPath]>,
  missing_dependencies: Arc<[ArcPath]>,
}
```

`NormalModuleFactory::create`（第 405–575 行）执行流程：
1. **上移 `resolved_module_type` 计算**：将第 548–566 行遍历 `effect_indices` 推导 `resolved_module_type / resolved_module_layer / resolved_side_effects / resolved_extract_source_map` 的纯内存循环移至 loader 解析之前（该段逻辑完全不依赖 `resolved_loaders`）。
2. **常规快路径（99% 模块：无 inline `!` loader 且命中的 `effects` 不含动态 `ModuleRuleUse::Func`）**：
   - 以 `RuleEffectCacheKey` 查 `self.rule_effect_cache: FxDashMap<RuleEffectCacheKey, CachedRuleEffect>`：
     - **命中**：直接 `Arc::clone(&cached.effect)`，以 `concat_string!(cached.request_prefix, resource)` 生成 `request`，并将 `cached.file_dependencies` / `missing_dependencies` 扩展进 `data`（100% 保全 Watch 模式下修改磁盘 loader 文件的 `FactorizeInfo` 失效追踪），**直接跳过整段 `resolve_each_with_metadata` 循环与 `get_rule_options` 查表**；
     - **未命中**：记录解析前 `data.file_dependencies` / `missing_dependencies` 起点，执行一次 `resolve_each_with_metadata` 与 `get_rule_options(&effect_indices, resolved_module_type)`，构造 `CachedRuleEffect` 存入 `rule_effect_cache` 并返回。
3. **特殊慢路径（<1% 模块：含 inline `!` loader 或动态 `ModuleRuleUse::Func`）**：
   - 按原逻辑单次解析 loader，复用 `get_rule_options` 返回的 `Arc<ModuleRuleOptions>` 构造独立的 `Arc<ResolvedModuleEffect>`，`NormalModule` 侧无任何分支差异。

---

### 2.3 `rspack_loader_runner::run_loaders` 免克隆

修改 `crates/rspack_loader_runner/src/runner.rs:207-230` 与 `crates/rspack_core/src/normal_module.rs:456-473`：
- 将 `run_loaders` 前两个参数由按值消费改为切片借用：
  ```rust
  pub async fn run_loaders<Context: Send>(
    loaders: &[Arc<dyn Loader<Context>>],
    loader_metadata: Option<&[Option<Arc<LoaderMetadata>>]>,
    resource_data: Arc<ResourceData>,
    plugin: Option<Arc<dyn LoaderRunnerPlugin<Context = Context>>>,
    context: Context,
    fs: Arc<dyn ReadableFileSystem>,
  ) -> (LoaderResult<Context>, Option<Error>)
  ```
- `NormalModule::build()` 中仅做 `let effect = Arc::clone(&self.effect);`（1 次原子引用计数自增），直接传 `&effect.loaders`、`effect.loader_metadata.as_deref()` 与 `effect.extract_source_map`，彻底消除每次模块构建的 2 次堆克隆。

---

## 三、涉及文件与验证

### 修改文件清单
1. `crates/rspack_loader_runner/src/runner.rs`：`run_loaders` 接收 `&[Arc<dyn Loader<Context>>]` 与 `Option<&[Option<Arc<LoaderMetadata>>]>`（同步适配内部单测调用点）。
2. `crates/rspack_core/src/normal_module.rs`：新增 `ResolvedModuleEffect`，替换 4 个旧字段，直读 `rule_options` 与借用 `effect` 调 `run_loaders`。
3. `crates/rspack_core/src/normal_module_factory.rs`：上移 `resolved_module_type` 计算，接入 `rule_effect_cache` 去重与 Watch `file_dependencies` 回填。

### 验证命令
```bash
cargo fmt --all --check
pnpm run lint:rs
pnpm run test:rs
pnpm run build:cli:dev
pnpm --dir tests/rspack-test run test:base
pnpm --dir tests/rspack-test run test -t "watchCases|loaderCases|configCases/loaders|configCases/rule-set"
```
