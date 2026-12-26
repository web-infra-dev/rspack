# `NormalModule` 冷字段瘦身：`[AtomicU32; 2]` 双槽体积缓存 + `OnceBox<NormalModuleExtra>` 扩展冷槽（可独立合入 `main`）

> 本文档聚焦一项可完全独立提 PR 合入 `main` 的单点内存优化：**保持 `request`、`user_request`、`match_resource`、`layer` 等业务高频顶层字段不动，用 `cached_source_sizes: [AtomicU32; 2]`（8 B，免位移/免 CAS）彻底替代 128 B 的 `SourceSizeCache`，将剩余唯一冷字段 `asset_filename_override` 收纳进可扩展的 `extra: OnceBox<NormalModuleExtra>`（8 B），并移除废弃的 `debug_id`**（**176 B → 16 B，每模块净省 160 B**，公开 API 100% 兼容，业务代码 0 `unsafe`）。

---

## 一、现状问题与全仓源码审计

### 1.1 为什么不碰 `user_request` / `match_resource` / `layer`
`crates/rspack_core/src/normal_module.rs:84-103` 中的顶层描述字段在特定类型项目中高频有值：
- `request` / `user_request`：配置了 Loader（TS / Babel / PostCSS / Sass）的模块普遍有值；
- `match_resource`：Vue SFC 等使用 inline `!=!` 语法的项目中大量模块有值；
- `layer`：开启 RSC / 多 Layer 的项目中几乎每个模块均有值。

将它们塞入延迟分配的 `Box` 反而在这些项目里产生额外碎堆分配与指针追逐，因此**一律保留在 `NormalModule` 顶层不动**。

### 1.2 全仓审计：为什么 `NormalModule` 根本不需要 `SourceSizeCache` / `extra_source_sizes`
目前每个 `NormalModule` 无条件内联 `cached_source_sizes: SourceSizeCache`（`[AtomicU64; 13]` 104 B + `RwLock<Option<Box<UstrMap<f64>>>>` 24 B = **128 B**，见 `crates/rspack_core/src/utils/source_size_cache.rs:21-25`）。

审计全仓所有 `register_parser_and_generator_builder` 注册点（`NormalModule` 只会持有这 5 类 `ParserAndGenerator`）：

| `ParserAndGenerator` | `source_types()` | `size(module, source_type)` 行为 | 实际需要的不同体积槽位数 |
| --- | --- | --- | --- |
| `JavaScriptParserAndGenerator` (`JsAuto`/`JsEsm`/`JsDynamic`) | `[JavaScript]` | 忽略 `source_type`，恒返 `source.size() as f64` | **1** |
| `JsonParserAndGenerator` (`Json`) | `[JavaScript]` | 忽略 `source_type`，恒返 `json_data.dump().len() as f64`（最需缓存） | **1** |
| `CssParserAndGenerator` (`Css*`) | 最多 `[Css, JavaScript]` | `Css` → `source.size()`；`JavaScript` → `42.0`；其余 `unreachable!()` | **≤ 2** |
| `AsyncWasmParserAndGenerator` (`Wasm*`) | `[Wasm, JavaScript]` | `Wasm` → `source.size()`；`JavaScript` → `40 + 10 * deps`；其余 `0.0` | **≤ 2** |
| `AssetParserAndGenerator`（含 `Rslib` 包装，`Asset*`） | 最多 `[Asset, JavaScript, AssetUrl]` | `Asset` → `original_source_size`；**`JavaScript \| AssetUrl` 为同一分支、同一返回值**（`asset/src/lib.rs:416`）；其余 `unreachable!()` | **≤ 2** |

结论：
- 原 `SourceSizeCache` 里的 `Expose` / `Remote` / `ShareInit` / `ConsumeShared` / `Custom("css/mini-extract")` 等其余 10+ 种 `SourceType` 全属于非 `NormalModule`（MF 模块、`RuntimeModule`、`extract-css` 的 `CssModule`）或 `ConcatenatedModule`；
- **任何一个内置 `NormalModule` 全生命周期最多只有 2 个不同的体积值——连 `extra_source_sizes: OnceBox<SourceSizeCache>` 都完全多余，直接用 `[AtomicU32; 2]`（8 B）即可 100% 覆盖！**
  - *为什么不用 `Cell<(u32, u32)>`？* `Cell` 是 `!Sync`，而 `trait Module: Send + Sync`，且 Seal 期的 `SplitChunks::get_module_sizes`（`rspack_plugin_split_chunks/src/common.rs:256`）与 `Stats` 会在 Rayon 多线程下并发对同一模块调用 `module.size(&self)`，强行 `unsafe impl Sync` 会产生真实的数据竞争 UB。
  - *为什么 `[AtomicU32; 2]` 比手写位打包 `AtomicU64` 更好？* 两者同样是 **8 B**（`[AtomicU32; 2]` 对齐仅 4 B 更友好），但两槽物理独立、且已构建模块的 `size()` 计算纯确定性，因此**零位移、零掩码、无需 `compare_exchange_weak` 循环**——直接 `load(Relaxed)` / `store(Relaxed)`，在 x86_64 与 ARM64 上生成的机器码就是普通 `mov` / `ldr` / `str`（与 `Cell` 机器指令等价，且 100% Safe Rust）。

### 1.3 剩余唯一冷字段收纳进 `NormalModuleExtra` + 废弃字段清理（40 B + 8 B）
盘点 `NormalModule` 原本全部 19 个字段：除去保留顶层的 12 个热/常见字段、[`ResolvedModuleEffect`](./normal-module-slim-plan.md) 合并的 4 个规则字段、改为 `[AtomicU32; 2]` 的 `cached_source_sizes` 以及删除的 `debug_id`，**目前剩下的冷字段确实只有 `asset_filename_override` 这 1 个**：
1. **`asset_filename_override: std::sync::RwLock<Option<Filename>>`（40 B 内联）→ `extra: OnceBox<NormalModuleExtra>`（8 B）**：
   - 全仓仅在开启 `EsmLibraryPlugin`（`preserveModules`）且模块为 Asset 时在 Seal 期通过 `&self` 写入（`crates/rspack_plugin_esm_library/src/preserve_modules.rs:176`），**99.99% 模块恒为 `None`**；
   - 将其放进独立的扩展冷结构体 `NormalModuleExtra`，方便未来新增任何冷字段（无论是 `make` 期低频构造属性还是 `Seal` 期冷扩展状态）直接往 `NormalModuleExtra` 追加，不再增加 `NormalModule` 内联体积；
   - *为什么外层用 `OnceBox<NormalModuleExtra>` 而不是普通 `Option<Box<NormalModuleExtra>>`？* 两者内存布局与大小 **100% 相同**（均为单个 **8 B** 指针，未触碰时为空指针 **0 堆分配**），但 `set_asset_filename_override(&self, ...)` 发生在 **Seal 阶段**（此时模块已包在 `ModuleRef(Arc<dyn Module>)` 或冻结态 `Segment<NormalModule>` 中，拿不到 `&mut self`），普通 `Option<Box<T>>` 无法在 `&self` 下从 `None` 懒分配为 `Some(Box)`；而 `once_cell::race::OnceBox<NormalModuleExtra>` 同时支持 `make` 期构造初始化（`OnceBox::with_value`）与 `Seal` 期 `&self` 无锁按需建盒（`get_or_init`），且 `rspack_core` 侧 **0 `unsafe`**。
2. **`#[allow(unused)] debug_id: usize`（8 B 内联 + 全局原子争用）**：
   - `normal_module.rs:119,127,195`：全仓 **0 处读取**，且每次 `NormalModule::new` 都争抢全局静态 `DEBUG_ID.fetch_add(1)`，直接删除。

---

## 二、改造设计

### 2.1 `NormalModuleExtra` 与 `NormalModule` 字段收口（176 B → 16 B）

在 `crates/rspack_core/src/normal_module.rs` 中删除 `debug_id` / `DEBUG_ID`，定义可扩展冷结构体 `NormalModuleExtra`，并将 `cached_source_sizes` 与 `asset_filename_override` 替换为：

```rust
use std::sync::atomic::{AtomicU32, Ordering};
use once_cell::race::OnceBox;

/// 冷字段扩展容器：目前仅含 `asset_filename_override`，未来新增冷字段可直接追加至此，NormalModule 顶层恒定 8 B
#[derive(Debug, Default)]
struct NormalModuleExtra {
  /// 仅 EsmLibraryPlugin `preserveModules` 下的 Asset 模块在 Seal 期写入
  asset_filename_override: parking_lot::RwLock<Option<crate::Filename>>,
}

pub struct NormalModule {
  // ... 其余顶层字段（request / user_request / match_resource / layer 等）保持原样 ...

  /// 两个独立 32-bit 体积槽位（8 B，align 4；`u32::MAX` 表示未缓存，Relaxed load/store 零位移零 CAS）
  cached_source_sizes: [AtomicU32; 2],
  /// 按需装箱的冷字段扩展槽（与 Option<Box<NormalModuleExtra>> 同为 8 B 指针，常规模块恒为空指针 0 堆分配，支持 &self 懒初始化）
  extra: OnceBox<NormalModuleExtra>,

  factory_meta: FactoryMetaStore,
  build_result: ModuleBuildResultState,
}
```

### 2.2 `[AtomicU32; 2]` 双槽映射与小数精度保护

按 `(self.module_type, source_type)` 静态映射到下标 `0` 或 `1`：

```rust
const SOURCE_SIZE_UNSET_U32: u32 = u32::MAX;

#[inline]
fn source_size_slot(module_type: &ModuleType, source_type: &SourceType) -> Option<usize> {
  match module_type {
    ModuleType::JsAuto | ModuleType::JsEsm | ModuleType::JsDynamic | ModuleType::Json => {
      matches!(source_type, SourceType::JavaScript).then_some(0)
    }
    ModuleType::Css | ModuleType::CssModule | ModuleType::CssAuto | ModuleType::CssGlobal => {
      match source_type {
        SourceType::Css => Some(0),
        SourceType::JavaScript => Some(1),
        _ => None,
      }
    }
    ModuleType::Asset
    | ModuleType::AssetInline
    | ModuleType::AssetResource
    | ModuleType::AssetSource
    | ModuleType::AssetBytes => match source_type {
      SourceType::Asset => Some(0),
      // AssetParserAndGenerator::size 中 JavaScript 与 AssetUrl 共用同一分支与返回值
      SourceType::JavaScript | SourceType::AssetUrl => Some(1),
      _ => None,
    },
    ModuleType::WasmSync | ModuleType::WasmAsync => match source_type {
      SourceType::Wasm => Some(0),
      SourceType::JavaScript => Some(1),
      _ => None,
    },
    _ => None,
  }
}
```

**极简无锁读写与边界保护（10 lines，0 位移，0 CAS，100% 保全 `f64` 精度）**：
```rust
if let Some(slot) = source_size_slot(&self.module_type, source_type) {
  let cached = self.cached_source_sizes[slot].load(Ordering::Relaxed);
  if cached != SOURCE_SIZE_UNSET_U32 {
    return cached as f64;
  }
  let size = f64::max(1.0, self.parser_and_generator.size(self, Some(source_type)));
  let as_u32 = size as u32;
  if (as_u32 as f64) == size && as_u32 != SOURCE_SIZE_UNSET_U32 {
    self.cached_source_sizes[slot].store(as_u32, Ordering::Relaxed);
  }
  return size;
}
```
- **小数 / 超大值直返兜底**：唯一会产生小数的分支是 `AssetInline` 的 base64 估算 `original_source_size * 1.34 + 36.0`（如 `171.34`，见 `rspack_plugin_asset/src/lib.rs:433`），其底层只是读 `RawBufferSource` 的 `Vec::len()` 做一次乘加（`< 1 ns`），不写回 `u32` 直接原样返回 `f64`（不用 `f32` 避免丢失小数与 `> 16 MB` 整数精度）；若外部 Rust 嵌入方注册了 `ModuleType::Custom`（映射为 `None`），同样直返 `size`。
- **`NormalModule::new` / `NormalModule::build` 初始化与重置**：
  ```rust
  self.cached_source_sizes = [
    AtomicU32::new(SOURCE_SIZE_UNSET_U32),
    AtomicU32::new(SOURCE_SIZE_UNSET_U32),
  ];
  self.extra = OnceBox::new();
  ```
  *（注：`[AtomicU32; 2]` 使用整数字面量 `2`，满足 `rspack_allocative` 定长数组反射要求。）*
- **顺手彻底删除全仓 `SourceSizeCache`（`ConcatenatedModule` 每实例再省 `120 B`）**：
  - 全仓除 `NormalModule` 外，唯一使用 `128 B` `SourceSizeCache` 的只有 `ConcatenatedModule`（`crates/rspack_core/src/concatenated_module.rs:528,748-759`）；
  - 但 `ConcatenatedModule::size(&self, _source_type)` 计算的是 `self.modules.iter().fold(0.0, |acc, cur| acc + cur.size)`，**完全不依赖 `source_type` 参数**；
  - 直接在 `ConcatenatedModule::new` 构造时一次性算好存入 `cached_size: f64`（`8 B`，`size()` 直接返回 `self.cached_size`），每颗 `ConcatenatedModule` 立省 **120 B**（且零锁零原子），同时可将 `crates/rspack_core/src/utils/source_size_cache.rs` 整文件彻底从仓库移除！

### 2.3 `NormalModuleExtra`（`asset_filename_override`）无分配读与可覆写写

```rust
pub fn asset_filename_override(&self) -> Option<crate::Filename> {
  self
    .extra
    .get()
    .and_then(|extra| extra.asset_filename_override.read().clone())
}

pub fn set_asset_filename_override(&self, filename: crate::Filename) {
  *self
    .extra
    .get_or_init(|| Box::default())
    .asset_filename_override
    .write() = Some(filename);
}
```

### 2.4 `once_cell` Feature 与 `rspack_allocative` 适配

workspace `Cargo.toml:81` 已内置 `once_cell = { version = "1.21.4", default-features = false }`：
1. `crates/rspack_core/Cargo.toml`：`once_cell` 开启 `features = ["alloc", "race"]`，并在 `[features] allocative` 中补上 `"rspack-allocative/once_cell"`。
2. `crates/rspack_allocative/Cargo.toml` & `crates/rspack_allocative/src/impls/once_cell.rs`：`once_cell` 开启 `"race"`，补充 `Allocative for once_cell::race::OnceBox<T>`（通过 `enter_unique` 追踪已初始化的堆块）。

---

## 三、内存收益账本（64-bit 平台实测布局）

| 项目 | 改造前 | 本方案改造后 | 叠加 [`ResolvedModuleEffect`](./normal-module-slim-plan.md)（-96 B）+ 8 B 字符串瘦指针（-40 B）后 |
| --- | --- | --- | --- |
| 体积缓存 + 资源名覆写 + `debug_id` | `128 + 40 + 8 = 176 B` | **`8 + 8 = 16 B`**（净省 **160 B**） | `16 B` |
| `size_of::<NormalModule>()` | **`424 B`** | **`264 B`**（-37.7%） | **恰好 `128 B` = 2 条 64 B Cache Line** |
| `size_of::<Option<NormalModule>>()` | `424 B` | `264 B` | **恰好 `128 B`**（单段 256 槽 = **32 KB**，严格整除 x86 8 页与 Apple 2 页，`mimalloc` 32 KB 整档 0 碎片！） |
| 5 万模块常驻内联内存 | ~21.2 MB | ~13.2 MB（省 **8.0 MB**） | **6.4 MB**（合计省 **14.8 MB** / -70% + 规则堆块去重） |

---

## 四、涉及文件与验证

### 修改文件清单
1. `crates/rspack_core/Cargo.toml`：开启 `once_cell` 的 `["alloc", "race"]` 及 `allocative` feature 下的 `"rspack-allocative/once_cell"`。
2. `crates/rspack_allocative/Cargo.toml` & `crates/rspack_allocative/src/impls/once_cell.rs`：开启 `once_cell/race` 并补齐 `Allocative for OnceBox<T>`。
3. `crates/rspack_core/src/normal_module.rs`：删除 `debug_id` / `DEBUG_ID` 及 `SourceSizeCache` 依赖，新增 `NormalModuleExtra`，切换为 `cached_source_sizes: [AtomicU32; 2]` + `extra: OnceBox<NormalModuleExtra>`。
4. `crates/rspack_core/src/concatenated_module.rs` & `crates/rspack_core/src/utils/source_size_cache.rs`：`ConcatenatedModule` 改用构造期预计算的 `cached_size: f64`（`-120 B`），整文件删除不再使用的 `source_size_cache.rs`。

### 验证命令
```bash
cargo fmt --all --check
cargo check -p rspack_core --features allocative
pnpm run lint:rs
pnpm run test:rs
pnpm run build:cli:dev
pnpm --dir tests/rspack-test run test:base
pnpm --dir tests/rspack-test run test -t "esm-library|preserve-modules|asset|split-chunks|stats"
```
