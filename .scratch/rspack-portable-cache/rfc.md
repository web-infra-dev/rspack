# RFC: Rspack new_cache 可移植缓存（portable cache）

| 字段       | 内容                                                                                                                                                                                              |
| ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 状态       | Draft                                                                                                                                                                                             |
| 目标范围   | 第一期覆盖 `CacheValidator` 与 `ModuleBuildCache`（`Compilation/modules`）；二期扩展到 `Compilation/codeGeneration`、`ResolverCache`、`LoaderCache`、`BoxSource` 多根 source map 与默认根自动探测 |
| 可移植等级 | 第一期保证同操作系统跨目录与跨机器可移植（CI 多机、git worktree、本地目录搬迁）；磁盘格式保持跨平台兼容（UTF-8、POSIX `/` 分隔符、rkyv 0.8 小端 32-bit 布局）                                     |

---

## 1. 背景与目标

### 1.1 `new_cache` 现状缺口

当前 `new_cache` 已经具备 `CacheCodec` 传入机制，但便携能力尚未打通，且底层路径工具存在设计缺陷：

1. **编解码未开启便携根表**：`crates/rspack_core/src/new_cache/mod.rs:62` 与 `crates/rspack_core/src/new_cache/loader_cache.rs:149` 均硬编码 `CacheCodec::new(None)`，完全忽略 `cache.portable` 配置。
2. **`AsInternedPath` 绑定原生字节与平台**：`crates/rspack_paths/src/cacheable.rs:18-69` 直接序列化 `OsStr::as_encoded_bytes()`，既没有读取 `ContextGuard` 中的根映射，也在反序列化时假设来源与目标机器拥有相同的 Rust 版本与操作系统平台（`crates/rspack_paths/src/lib.rs:153-162`）。
3. **旧 `PortablePath` 对根外路径使用 `../`**：`crates/rspack_cacheable/src/utils/portable_path.rs:24-85` 仅支持单一 `project_root`，把根外路径转成 `../../other/...`。只要新目录的层级深度变化，反序列化就会静默拼出错误路径，也无法表达 pnpm global store 或 `npm link` 等独立外部根。
4. **旧 `PortableString` 正则替换存在多重边界缺陷**：`crates/rspack_cacheable/src/utils/portable_string.rs:8-172` 依赖按编译平台区分的 `PATH_REGEX`。它在路径含空格或特殊字符时匹配失败，无法处理 Windows 正斜杠路径 `C:/...` 与无末尾斜杠的目录路径，并且会把 `<project>/src/a.js` 中的 `>` 当作边界符号进而误改 `/src/`。
5. **`Snapshot` 默认策略与 symlink 哈希未考虑搬迁**：`packages/rspack/src/config/defaults.ts:274-280` 在 `dev` 模式下对 `snapshot.module` 与 `snapshot.resolve` 仅开启 `{ timestamp: true }`，在全模式下对 `snapshot.contextModule` 也仅开启 `{ timestamp: true }`。搬迁目录或 CI `git clone` 都会重置 `mtime` 并导致大面积失效。同时 `crates/rspack_core/src/new_cache/snapshot/file_system_info.rs:717-771` 直接把 symlink 拼接后的绝对路径目标写入 `timestamp_hash` 与 `hash`，搬迁后即使文件内容一致也会失效。

### 1.2 第一期目标与非目标

**第一期目标：**

1. 支持通过 `cache.portable.projectRoots` 配置多个命名物理根，内部由 `ProjectRootTable` 统一提供绝对路径 re-root 与还原能力，同时把旧 `PortablePath` 统一收口到该机制。
2. 改造 `AsInternedPath`，对命中 `ProjectRootTable` 的绝对路径存储 `(root_name, rel_posix)`，对根外绝对路径去重输出警告并保留原生路径，且保持 archive 内指针共享。
3. 在开启 `cache.portable` 时于创建期将 `ModuleIdentifier` 的路径段 re-root 为 `<rootName>/rel/path`，使 `ModuleBuildCache`（`Compilation/modules`）的缓存 Key 自动具备可移植性，无需新增额外的 `CacheKey` 序列化协议。
4. 完成 `ModuleBuildCache` 可达类型传递闭包内的路径迁移与结构化重建，配合 `Snapshot` 默认 `hash: true` 策略与 symlink 相对化哈希，实现标准与插件模块在跨目录、跨同系统机器搬迁后的高命中率。

**明确非目标（留待二期）：**

- 第一期不承诺跨操作系统直接复用同一份缓存文件（例如 macOS 构建产物在 Linux CI 消费），因为不同平台的原生依赖包（如 `@rspack/binding-*`）在 `build_dependencies` 中路径不同。
- `ResolverCache`、`LoaderCache`（含原始 `source_map` 归一化与全局单例隔离）、`Compilation/codeGeneration`、`BoxSource` 多根 source map 处理、以及默认根（lockfile 与 pnpm GVS）自动探测均不在第一期验收阻塞范围内。

---

## 2. 竞品调研与借鉴

### 2.1 横向对比

| 维度             | Turbopack (Next.js)                                                                                                                           | Parcel v2                                                                                                             | Webpack 5                                                                                               | Rspack `new_cache` 现状                                             |
| ---------------- | --------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------- |
| 路径建模         | `FileSystemPath` 强制存逻辑文件系统句柄与 POSIX 相对路径（`turbopack/crates/turbo-tasks-fs/src/path.rs:25-36`）                               | Flow 不透明类型 `ProjectPath`（单根 POSIX 相对字符串，`packages/core/core/src/projectPath.js:9-87`）                  | 全程原生绝对路径，`makePathsRelative` 仅用于输出 ID，未接入缓存（`lib/module/NormalModule.js:907-915`） | `InternedPath` 存原生 `OsStr` 字节，`Context` 存原始 `Atom`         |
| 多根与根外路径   | `DiskFileSystemMap` 支持 `project`、`@<key>` 与 pnpm GVS `gvs` 根，要求各根互不重叠（`turbopack/crates/turbo-tasks-fs/src/fs_map.rs:18-109`） | 单一 `projectRoot`（向上搜 lockfile），根外路径回退为归一化绝对路径                                                   | 不支持多根与根外搬迁                                                                                    | 旧 `legacy_cache` 用单根 `../`；`new_cache` 未接入根表              |
| 缓存 Key 解耦    | `DiskFileSystem::new_internal` 接收 `Vc<RcStr>`，搬迁后 `TaskId` 不变（`crates/next-api/src/project.rs:568-589`）                             | 所有图节点 ID 与缓存 Key 使用 `fromProjectPathRelative`（`packages/core/core/src/RequestTracker.js:1435-1441`）       | Key 直接包含绝对路径，搬迁 100% 未命中                                                                  | `CacheKey(Arc<str>)` 直接存绝对路径 `ModuleIdentifier`              |
| 存储引擎格式     | `turbo-persistence`（纯字节 LSM，无路径无架构绑定）                                                                                           | LMDB 绑定 OS 页大小，`v8.serialize` 绑定 V8 版本                                                                      | `.pack` + `v8.serialize` 绑定 V8 版本                                                                   | `rspack-turbo-persistence` + `rkyv 0.8`（固定小端 32-bit 相对指针） |
| 失效校验可移植性 | 去掉 `mtime`，叶子 IO 标 `session_dependent` 并仅持久化内容 hash                                                                              | 依赖 `@parcel/watcher` 快照，macOS 搬迁触发根 `create` 全量标脏（`packages/core/core/src/RequestTracker.js:886-904`） | `dev` 与 `contextModule` 仅用 `timestamp`，symlink 哈希绝对目标（`lib/fs/FileSystemInfo.js:3907-3916`） | 沿用 Webpack 策略，symlink 哈希绝对目标                             |

### 2.2 关键经验与避坑清单

1. **Turbopack 的 4 条经验**：
   - 命名多根架构可以自然支持 pnpm global store 与 `npm link`，比把工作区根目录放宽到 `/` 更安全。
   - Windows 路径必须内部统一规整大小写盘符并处理 `\\?\` 前缀，不能依赖外部调用方保持格式一致（`turbopack/crates/turbo-tasks-fs/src/disk.rs:784-852`）。
   - 不要为了检查存在性而缓存带绝对路径的 `std::io::Error`，否则搬迁后会因为错误消息不同引发失效。
   - 搬迁测试必须统计搬迁后实际重跑的工作量（例如任务执行次数或缓存 `reused` 计数），只看构建成功无法发现缓存暗中全量未命中（`test/e2e/app-dir/turbopack-portable-build-cache/turbopack-portable-build-cache.test.ts:40-255`）。
2. **Parcel v2 的 3 条教训**：
   - 缓存数据本身可移植不等于失效校验可移植。Parcel v2 把内部图路径全相对化了，但 `@parcel/watcher` 快照在目录搬迁时会清空请求图缓存。Rspack 的 `Snapshot` 校验本身基于文件状态，只需补齐 `hash: true` 默认策略与 symlink 相对化即可避免这一问题。
   - 路径泄漏检查测试不能只扫未压缩文本，否则会被压缩数据块与跳过的快照文件遮蔽漏洞（`packages/core/test-utils/src/utils.js:1262-1316`）。
   - 必须使用路径组件边界检查而不是字符串 `startsWith("..")`，避免误伤类似 `..foo` 的合法目录名。
3. **Webpack 5 的 1 条启示**：
   - `NormalModule` 的 `request` 与 `userRequest` 本质上可由结构化的 `loaders`、`matchResource` 与 `resourceData` 推导。持久化缓存无需保存重复拼接的绝对路径字符串。

---

## 3. 核心架构设计

### 3.1 配置设计

在现有 `cache.portable?: boolean`（`packages/rspack/src/config/types.ts:2243-2247`）基础上扩展为支持对象配置：

```ts
// packages/rspack/src/config/types.ts
export type PortableCacheOptions = {
  /**
   * 逻辑根名到物理绝对路径的映射。
   * 开发阶段默认为空对象 {}，用户可按需配置多个根以支持 monorepo、pnpm store 或 npm link。
   */
  projectRoots?: Record<string, string>;
};

export type PersistentCacheOptions = {
  // ...
  portable?: boolean | PortableCacheOptions;
};
```

对应 NAPI 原始类型（`crates/rspack_binding_api/src/raw_options/raw_cache/mod.rs:13-21`）与 Rust 核心配置（`crates/rspack_core/src/options/cache.rs:35-45`）：

```rust
// crates/rspack_core/src/options/cache.rs
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortableCacheOptions {
  pub project_roots: Vec<(String, Utf8PathBuf)>,
}

pub struct PersistentCacheOptions {
  // ...
  pub portable: Option<PortableCacheOptions>,
}
```

配置归一化规则（`packages/rspack/src/config/normalization.ts:310`、`packages/rspack/src/config/defaults.ts:257`、`packages/rspack/src/config/adapter.ts:186`）：

1. `cache.portable` 默认为 `false`（对应 Rust 侧 `None`）。
2. 当用户传入 `portable: true` 或 `portable: {}` 时，归一化为 `{ projectRoots: {} }`（开发阶段不设置默认根，空对象方便开发者按需显式指定）。
3. 用户在 `projectRoots` 中传入的路径在 JS 归一化阶段允许相对路径并解析为基于 `config.context` 的绝对路径，随后交由 Rust 侧校验与构建索引。

**后续默认根自动探测规划（二期）：**

未来补充默认首根时，将从 `context` 向上搜索 workspace 与 lockfile 标记（包含 `pnpm-workspace.yaml`、`lerna.json`、`pnpm-lock.yaml`、`package-lock.json`、`yarn.lock`、`bun.lock`、`bun.lockb`），同时检测 `.git`（兼容普通目录与 worktree 文件两种形式）并在 `$HOME` 截断。对于 pnpm global virtual store，可参考 Turbopack 向上读取 `node_modules/.modules.yaml` 中的 `virtualStoreDir` 自动注册内置根。

### 3.2 `ProjectRoots` trait 与 `ProjectRootTable`

**Crate 依赖边界设计：**

`rspack_paths` 依赖 `rspack_cacheable`（`crates/rspack_paths/Cargo.toml:22`），而 `rspack_core` 同时依赖 `rspack_paths` 与 `rspack_cacheable`，且 `Logger` trait 与 `InfrastructureLogger` 定义在 `crates/rspack_core/src/logger.rs:101,254`。因此：

- 在 `crates/rspack_cacheable/src/context.rs` 定义极简的只读 trait `ProjectRoots`，`CacheableContext` 仅保留单一方法 `project_roots`。不需要新增任何 `CacheableLogger` trait，也不在 `CacheableContext` 上添加 `get_logger`、`report_external_path` 或 `reject_external_paths_on_decode`。
- 在 `crates/rspack_core/src/cache/project_root_table.rs` 实现 `ProjectRootTable`，直接持有 `Option<Arc<InfrastructureLogger>>` 与 `DashSet<InternedPath>` 完成告警去重与日志输出。

```rust
// crates/rspack_cacheable/src/context.rs
pub trait ProjectRoots {
  /// 命中时返回指向稳定根名字符串的切片与归一化 POSIX 相对路径。
  /// 未命中时由实现方完成日志告警与去重，并返回 None。
  fn re_root(&self, path: &Path) -> Option<(&str, String)>;

  /// 将逻辑根名与 POSIX 相对路径还原为当前宿主机的绝对路径。
  fn resolve(&self, root: &str, rel: &str) -> Result<PathBuf>;
}

pub trait CacheableContext: Any {
  fn project_roots(&self) -> Option<&dyn ProjectRoots> {
    None
  }
}
```

```rust
// crates/rspack_core/src/cache/project_root_table.rs
#[derive(Debug)]
pub struct ProjectRootTable {
  /// 含词法归一化路径与 canonicalize 别名，按路径组件深度降序、字节长度降序排列。
  matchers: Vec<(PathBuf, Arc<str>)>,
  /// 反序列化查表，root_name 映射到目标物理根路径。
  by_name: FxHashMap<Arc<str>, PathBuf>,
  /// 直接复用 rspack_core::InfrastructureLogger 进行去重警告。
  logger: Option<Arc<InfrastructureLogger>>,
  reported_external_paths: DashSet<InternedPath>,
}
```

**`ProjectRootTable` 构造与匹配规则：**

1. **合法性校验**：在配置解析边界拒绝空 `root_name`、重复 `root_name`、非法字符（仅允许 ASCII `[A-Za-z0-9_@.-]`）以及非绝对 `abs_path`。
2. **嵌套根与冲突规则**：允许配置存在父子包含关系的多个根（例如根 A 为 `/repo`，根 B 为 `/repo/.pnpm-store`），匹配时按路径组件数量降序、字节长度降序调用 `Path::strip_prefix`，命中首个即为最长组件前缀。同时禁止两个不同的 `root_name` 映射到同一归一化路径或同一 canonical 路径，保证双向映射无歧义。
3. **跨平台路径归一化与别名索引**：
   - Windows 上统一调用 `strip_dos_device_path_prefix`（`crates/rspack_paths/src/lib.rs:50-77`）并将盘符转为大写，消除 `\\?\c:\` 与 `C:\` 混用造成的匹配失败。
   - 初始化时对每个根同时索引「词法归一化路径」和「best-effort `fs::canonicalize` 路径」（作为同一 `Arc<str>` 根名的第二个匹配项），解决 macOS `/var` 与 `/private/var` 等系统级软链接导致 `rspack_resolver` 产出真实路径无法命中的问题。
4. **根外路径与相对路径区分**：
   - `re_root(&self, path: &Path)` 首先判断 `path.is_absolute()`。非绝对路径（含相对路径、空路径、`http://` 或 `data:` URL）直接返回 `None` 且**不告警**。
   - 绝对路径逐项比对 `matchers`，命中则把 `strip_prefix` 结果按 POSIX `/` 拼接返回 `Some((root_name.as_ref(), rel_posix))`（根本身返回 `""`）。
   - 未命中时把路径写入 `reported_external_paths`，首次插入成功即通过 `logger.warn(...)` 提示用户将该外部目录加入 `cache.portable.projectRoots`。
5. **逻辑字符串格式化接口**：`ProjectRootTable` 额外提供 `format_path(&self, path: &Path) -> String`，命中时生成 `<rootName>/rel/path`（根本身为 `<rootName>`），未命中或非绝对路径原样返回并复用上述去重告警。该方法供 `ModuleIdentifier` 创建与 `FileSystemInfo::read_context` 直接调用。
6. **反序列化还原与安全边界**：`resolve(&self, root: &str, rel: &str)` 先查 `by_name`，找不到根名则返回 `Err(Error::MissingProjectRoot)` 使当前缓存条目降级 miss 并给出明确警告；找到后检查 `rel` 不包含 `Component::ParentDir`（`..`）与根组件，再按 `/` 分段 `push` 到物理根 `PathBuf`，自然生成当前 OS 分隔符的路径。

**实例共享链路：**

`Compiler` 初始化时构造一次 `Option<Arc<ProjectRootTable>>`，同步共享给 `CacheCodec`、`FileSystemInfo`、`Compilation`、`NormalModuleFactory`、`ContextModuleFactory` 与需要构造 `ModuleIdentifier` 的插件。这样序列化过程与模块创建过程共享同一个 `reported_external_paths` 集合，相同外部路径在整个构建生命周期内最多告警一次。

### 3.3 `InternedPath` 序列化与旧 `PortablePath` / `PortableString` 收口

改造 `crates/rspack_paths/src/cacheable.rs:18-69`，将序列化载荷收简为 2 个变体，并保留 `rkyv` 指针共享与池化去重：

```rust
#[derive(Archive, Serialize, Deserialize)]
pub enum ArchivedInternedPathPayload {
  /// 原样字节（用于非 portable 模式、相对路径、或不在 projectRoots 内的绝对路径）
  Raw(Vec<u8>),
  /// 命中 ProjectRoots 后转为逻辑根名与 POSIX 相对路径
  Rooted {
    root: SharedRootName, // ArchivedRc<ArchivedString, RootNameFlavor>，archive 内共享
    rel: String,
  },
}
```

**编码与解码规则：**

1. **Archive 内双层共享优化**：
   - 外层保留 `ArchivedRc<ArchivedInternedPathPayload, AsInternedPath>`，以 `ptr::from_ref(field.0.header()).addr()` 为 key 调用 `serializer.start_sharing`，保证同一 archive 内重复 `InternedPath` 只转换和写入一次。
   - 内部 `SharedRootName` 以 `re_root` 返回的 `&str` 指针地址（直接指向 `ProjectRootTable` 内部稳定的 `Arc<str>` 缓冲区，且通过独立的地址空间或辅助 key 与 `InternedSlice` header 区分）调用 `serializer.start_sharing`，每个 `root_name` 在单次 archive 中只写入一次字符串。
   - 反序列化侧接入 `rkyv::de::Pooling`，同一 archive 内重复引用同一 `InternedPath` 时只执行一次 `resolve` 与一次全局表查找。
2. **序列化分支**：仅当 `guard.project_roots()` 为 `Some(roots)` 且 `field.as_path().is_absolute()` 时调用 `roots.re_root(field.as_path())`；命中则写 `Rooted`，未命中（已由 `ProjectRootTable` 去重告警）则写 `Raw`。相对路径与非 portable 模式直接写 `Raw`。开启 portable 模式时禁止把不可跨平台的 `OsStr` 私有编码写入磁盘，未命中绝对路径走 UTF-8 校验后写入 `Raw`。
3. **反序列化分支**：
   - `Rooted { root, rel }` 调用 `roots.resolve(root, rel)` 还原物理路径（若缺少 `project_roots` 或缺少对应 `root` 名，返回错误由 `FileCacheStrategy` 捕获并降级该条目 miss）。
   - `Raw(bytes)` 在 `project_roots().is_some()` 时走 `std::str::from_utf8` 后构造 `InternedPath`，仅在非 portable 模式走现有的 `InternedPath::from_bytes(bytes)` 快速路径（`crates/rspack_paths/src/lib.rs:153-162`）。

**收口旧 `PortablePath` 与清除 `PortableString` 干扰：**

- 将 `crates/rspack_cacheable/src/utils/portable_path.rs:24-85` 统一切换为使用 `guard.project_roots()`（同样仅对绝对路径查表，相对路径直接保持）。由此 `Utf8PathBuf`、`DescriptionData::path`、`AsAliasValue`、`StorageOptions` 与 `PathMatcher::String` 同步升级为支持多根，旧单根 `path.relative(root)` 与 `../` 逻辑删除。
- `legacy_cache`（`crates/rspack_core/src/legacy_cache/persistent/mod.rs:55-60`）只需在构造 `CacheCodec` 时把单根 `[("project", context)]` 传给 `ProjectRootTable` 即可无缝兼容。
- **关键避坑点**：`crates/rspack_collections/src/identifier.rs:105-113` 当前使用 `PortableString` 对 `Identifier` 执行 `PATH_REGEX` 替换。开启 `cache.portable` 后 `ModuleIdentifier` 已含 `<project>/src/index.js`，而 `crates/rspack_cacheable/src/utils/portable_string.rs:16` 会把 `>` 当作前缀边界，把 `/src/` 误认为 Unix 绝对路径并改写损坏。因此 `new_cache` 路径下必须跳过 `PortableString` 正则替换，让 `Identifier` 直接序列化原始字符串（可由 `CacheableContext` 或配置区分，或在 `legacy_cache` 完全下线后删除 `PortableString`）。

### 3.4 创建期 re-root `ModuleIdentifier` 与 `CacheKey` 复用

1. **保持 `ModuleIdentifier` 现有类型定义**：继续保持 `pub type ModuleIdentifier = Identifier`（`crates/rspack_core/src/module.rs:710`），即 8 字节 `Copy` 的 `Ustr` 句柄，零改造全库 778 处引用与 683 处 `IdentifierMap` / `IdentifierSet`。
2. **创建期格式化逻辑标识**：仅当 `cache.portable` 开启时，所有模块工厂与 `create_id` / `create_identifier` 在拼接 `ModuleIdentifier`（以及包含路径的 `ResourceIdentifier`）前，调用 `project_root_table.format_path(path)` 将其中的物理路径段转为 `<rootName>/rel/path`（根本身为 `<rootName>`）。非 portable 模式保持零开销且输出完全不变。
3. **`CacheKey` 原地复用**：由于 `ModuleIdentifier` 与 `AsyncDependenciesBlockIdentifier` 自身已经是 `<rootName>/rel/path` 形态，`ModuleBuildCache`（`crates/rspack_core/src/compilation/build_module_graph/module_build_cache.rs:50,137`）继续直接传 `module.identifier().as_str()` 给 `CacheFacade`，`CacheKey(Arc<str>)` 与 `Compilation/codeGeneration` Key 均无需改变结构或增加额外序列化开销。
4. **调用方兼容口径**：
   - **`NormalModule.request` 与 `user_request`**：`crates/rspack_core/src/normal_module.rs:204-269` 过去在 `request == id` 时省略 `request` 并回退返回 `id`。`portable` 模式下 `id` 变为逻辑路径而 `no_parse`（`normal_module.rs:496`）、`contextify_source_url`（`normal_module.rs:992`）与 `lib_ident`（`normal_module.rs:809`）仍需要物理路径。解决方案是在内存期独立维护物理 `request` 与 `user_request`（或缓存物理态，仅在 `after_resolve` 改写时单独保存），序列化时省略标准 `request` 与 `user_request`，反序列化后由已经通过 `AsInternedPath` re-root 的 `loaders`、`match_resource` 与 `resource_data` 重新拼接还原。
   - **`JsLoader`**：`crates/rspack_binding_api/src/plugins/js_loader/resolver.rs:21-25` 中的 loader 路径字段拆分为物理 `InternedPath` 与 `query`，在 JS loader 执行上下文中直接提供物理路径给 Node.js `require()`，在 `NormalModule::create_id` 中经 `ProjectRootTable::format_path` 参与构建逻辑 `ModuleIdentifier`，在序列化中经 `AsInternedPath` 自动可移植。
   - **直接消费逻辑 `ModuleIdentifier` 的组件**：`crates/rspack_ids/src/id_helpers.rs:182`（计算 module ID）、`crates/rspack_plugin_javascript/src/runtime.rs:158`（模块排序）、`crates/rspack_core/src/context_module.rs:1307`（context module source URL）、`crates/rspack_core/src/stats/mod.rs:1648`（Stats 输出）与 `crates/rspack_binding_api/src/module.rs:574-585`（JS API `module.identifier()`）全部直接消费并透出 `<rootName>/rel/path`，不做昂贵的双向物理还原（接受开启 `cache.portable` 后 deterministic module ID 与 Stats identifier 变为逻辑格式）。

### 3.5 缓存校验层（`CacheValidator` 与 `Snapshot`）

1. **`CacheValidatorData` 环境校验**（`crates/rspack_core/src/new_cache/validator.rs:14-20`）：
   - 新增 `portable: bool` 与 `platform: (String, String)`（记录 `std::env::consts::OS` 与 `std::env::consts::ARCH`）。
   - `CacheValidator::validate` 在反序列化后优先检查 `portable` 与 `platform`，只要两者之一不匹配即返回对应失配结果并触发 `database.reset()`，避免非便携缓存与便携缓存混用或跨 OS 误读。
   - `configured_build_dependencies`、`build_dependencies` 与 `build_dependencies_snapshot` 已使用 `InternedPathSet` 与 `Snapshot`，接入 `AsInternedPath` 后自动支持跨目录校验。
2. **`Snapshot` 策略自动升级**（`packages/rspack/src/config/defaults.ts:274-280`）：
   - 当 `cache.portable` 开启时，未显式配置 `hash` 的 `snapshot.module`、`snapshot.resolve` 与 `snapshot.contextModule` 默认全部升级为 `{ timestamp: true, hash: true }`。
   - 本机同目录热构建继续享受 `mtime` 快速命中；搬迁目录、git worktree 或 CI 恢复缓存导致 `mtime` 与 `start_time` 变化时，自动回落到内容 hash 校验并命中缓存。
3. **`FileSystemInfo::read_context` 修复 symlink 绝对路径哈希**（`crates/rspack_core/src/new_cache/snapshot/file_system_info.rs:717-771`）：
   - `FileSystemInfo` 持有 `Option<Arc<ProjectRootTable>>`。
   - 在 `read_context` 读取 symlink 目标（L749-760）与 `context_value` 检测循环软链接（L718-722）时，先通过 `ProjectRootTable::format_path` 将目标路径转为 `<rootName>/rel/path` 字节后再喂入 `context_leaf` 计算 `timestamp_hash` 与 `hash`，确保 pnpm 虚拟存储目录下大量 symlink 的目录快照在搬迁后保持指纹不变。

---

## 4. `ModuleBuildCache` 全量类型审计与依赖顺序迁移路线

### 4.1 可达类型全景盘点

追踪 `crates/rspack_core/src/compilation/build_module_graph/` 确认：`AddTask`（`add.rs:40-54`）仅在进入 `BuildTask` 前短路跳过 `SelfModule`，其余全部构建模块（含子编译器与 `module_executor`）都会经过 `BuildTask::background_run`（`build.rs:42-77`）读写 `StoredCacheEntry<ModuleRef>`。全库 `#[cacheable_dyn]` 类型审计结果如下：

| 类别                                                                           | 全库总数   | 进入 `ModuleBuildCache`                                         | 涉路径需改造                                                     | 完全干净（免改）                                                                          |
| ------------------------------------------------------------------------------ | ---------- | --------------------------------------------------------------- | ---------------------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| `impl Module`                                                                  | 17         | **14**（`SelfModule`、`ConcatenatedModule`、`TempModule` 不进） | 14（含条件路径）                                                 | 0（全部包含 `BuildInfo` 与 `DependenciesBlockData`）                                      |
| `impl Loader<RunnerContext>`                                                   | 12         | 12（6 个生产 + 6 个测试）                                       | 3（`JsLoader`、`SwcLoader`、`ActionEntryLoader`）                | 9（`LightningCssLoader`、`ReactRefreshLoader`、`PreactRefreshLoader` 与 6 个测试 loader） |
| `impl ParserAndGenerator`                                                      | 6          | 6                                                               | **0**                                                            | **6 全部干净**                                                                            |
| `impl Dependency` / `DependencyCodeGeneration`                                 | 93         | 93                                                              | 63（其中 30+ 为条件 `request`）                                  | **30 全部干净**（含 `ModulePathNameDependency`，已延迟到 codegen 读取路径）               |
| `ConstDependency` / `CachedConstDependency` 构造点                             | 90 + 5     | 95                                                              | 13 处必含绝对路径 + 3 处 OS 分隔符相对路径 + 2 处 query/fragment | 77 处干净                                                                                 |
| `InitFragment` / `CodeGenerationDataItem` / `ParseMetaValue` / `RuntimeModule` | 无直接归属 | **0（均不在 `ModuleRef` 闭包内）**                              | 留待二期                                                         | 所有此类不参与 `ModuleBuildCache` 序列化                                                  |

### 4.2 类型依赖 DAG

```mermaid
flowchart TD
  W0["Wave 0: 配置 + ProjectRoots + ProjectRootTable + CacheValidator + Snapshot"]

  L0_IP["1.1 InternedPath (AsInternedPath)"]
  L0_PP["1.2 PortablePath (Utf8PathBuf / PathBuf / AliasValue)"]
  L0_CTX["1.3 Context (options/context.rs)"]
  L0_ID["1.4 Identifier 绕过旧正则 + format_path 规范"]

  L1_SNAP["Snapshot (11 maps/sets) + LoaderDependencies (4 sets) + CacheValidatorData"]
  L1_RD["2.1 ResourceData + DescriptionData"]
  L1_RES["2.2 Resolve (modules/roots/restrictions/alias key)"]
  L1_JL["2.3 JsLoader + LoaderRunnerOptions"]
  L1_CO["2.4 ContextOptions"]
  L1_BI["2.5 BuildInfo (IsolatedDts / value_dependencies / bailout)"]
  L1_ADB["2.6 AsyncDependenciesBlock"]

  W3_NM["3.1-3.2 NormalModule (create_id + request/user_request 重建)"]
  W3_CONST["3.3 ImportMetaPlugin + createRequire + WorkerDependency + ImportMetaRscDependency"]

  W4_CM["4.1 ContextModule + 8 ContextDeps + ContextElementDependency"]
  W4_CSS["4.2 CssModule + CssDependency (extract_css)"]
  W4_CORE["4.3 RawModule + ExternalModule + DllModule + DelegatedModule"]

  W5_LAZY["5.1 LazyCompilation (DependencyOptions + ProxyModule + Dependency)"]
  W5_MF["5.2 Module Federation (ConsumeShared + ProvideShared + Container/Fallback/Remote)"]
  W5_RSC["5.3 RSC (ClientModuleImport/Map + RscEntryModule/Dep + ActionEntryLoader)"]
  W5_RST["5.4 Rstest (7 ConstDep + OriginDeps + MockModuleIdDep + RstestImportDep)"]

  W6_TAIL["Wave 6: 条件绝对 request 字符串 + SwcLoader JSON + BoxSource 多根 SourceMap + Diagnostic"]

  W0 --> L0_IP
  W0 --> L0_PP
  W0 --> L0_CTX
  W0 --> L0_ID

  L0_IP --> L1_SNAP
  L0_IP --> L1_RD
  L0_PP --> L1_RD
  L0_PP --> L1_RES
  L0_IP --> L1_JL
  L0_CTX --> L1_CO
  L0_IP --> L1_CO
  L1_SNAP --> L1_BI
  L0_ID --> L1_ADB

  L1_RD --> W3_NM
  L1_JL --> W3_NM
  L1_BI --> W3_NM
  L1_ADB --> W3_NM
  L0_CTX --> W3_NM
  L0_ID --> W3_NM
  L0_IP --> W3_CONST
  W3_NM --> W3_CONST

  L1_CO --> W4_CM
  L1_RES --> W4_CM
  L0_ID --> W4_CM
  L0_IP --> W4_CSS
  L0_ID --> W4_CSS
  L0_CTX --> W4_CORE
  L0_ID --> W4_CORE

  L1_RES --> W5_LAZY
  L0_CTX --> W5_LAZY
  L0_IP --> W5_LAZY
  L0_CTX --> W5_MF
  L0_IP --> W5_MF
  L0_ID --> W5_MF
  L0_IP --> W5_RSC
  L0_ID --> W5_RSC
  L0_IP --> W5_RST

  W3_CONST --> W6_TAIL
  W4_CM --> W6_TAIL
  W5_RSC --> W6_TAIL
```

### 4.3 分波次迁移路线（Wave 0 至 wave 6）

#### Wave 0：底座、校验层与门禁先行（无上游依赖）

1. 完成第 3.1 节配置扩展、`ProjectRoots` trait、`ProjectRootTable`、以及第 3.5 节 `CacheValidatorData` 升级与 `Snapshot` 策略和 `read_context` 修复。
2. 替换 `crates/rspack_core/src/new_cache/mod.rs:62` 的 `CacheCodec::new(None)`，将 `ProjectRootTable` 接入 `FileCacheStrategy` 与 `FileSystemInfo`。
3. 提前落地第 5 节的 E2E 搬迁测试骨架与全库解码态路径扫描工具，作为后续每一波次的客观验收门禁。

#### Wave 1：高杠杆底层原语（依赖 wave 0，4 项并行）

| 编号    | 目标类型与位置                                                               | 改造要点                                                                                                                        | 直接解锁的上游类型                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| ------- | ---------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **1.1** | `InternedPath`（`crates/rspack_paths/src/cacheable.rs:18-69`）               | 落实 2 变体 `AsInternedPath`（`Raw` 与 `Rooted`），保留 `ArchivedRc` 共享、新增 `root_name` 共享与反序列化 `Pooling`            | `CacheValidatorData`、`Snapshot`（全部 11 个 map/set）、`LoaderDependencies`（4 个 set）、`JsLoader.2`、`DependencyOptions`（3 个 set）、`InternedPathList`                                                                                                                                                                                                                                                                                              |
| **1.2** | `PortablePath`（`crates/rspack_cacheable/src/utils/portable_path.rs:24-85`） | 统一切换到 `guard.project_roots()`，删除单根 `../` 逻辑，`legacy_cache` 传单根适配器                                            | `Utf8PathBuf`、`DescriptionData.path`、`AsAliasValue`、`StorageOptions`、`PathMatcher::String`                                                                                                                                                                                                                                                                                                                                                           |
| **1.3** | `Context`（`crates/rspack_core/src/options/context.rs:16-19`）               | 将内部 `Atom` 迁为 `InternedPath` 或基于 `ProjectRoots` 序列化（对非绝对路径如 `http://`、`data:`、`""` 直接写 `Raw`）          | **一次解锁 22 个结构体**：6 个 `Module`（`NormalModule`、`ContextModule`、`DllModule`、`LazyCompilationProxyModule`、`ConsumeSharedModule`、`RootModuleContext`）、8 个直连 `Dependency`（`ContextElementDependency`、`EntryDependency`、`LoaderImportDependency`、`DllEntryDependency`、`CommonJsRequireDependency`、`RequireResolveDependency`、`CommonJsRequireContextDependency`、`RequireResolveContextDependency`）以及 8 个 `ContextOptions` 依赖 |
| **1.4** | `Identifier`（`crates/rspack_collections/src/identifier.rs:105-113`）        | 在 `new_cache` 上下文中绕过旧 `PortableString` 正则，使创建期通过 `format_path` 写入 `<rootName>/rel/path` 的 `Ustr` 原样持久化 | 所有 `Module.identifier()`、`ModuleBuildCache` Key、`AsyncDependenciesBlock.id`、`Diagnostic.module_identifier` 与 25 个携带 `ResourceIdentifier` 的 `Dependency`                                                                                                                                                                                                                                                                                        |

**Wave 1 验收**：空项目与纯配置 `CacheValidator` 在目录搬迁后直接通过校验，不再触发 `database.reset()`。

#### Wave 2：共享复合基础类型（依赖 wave 1，6 项并行）

| 编号    | 目标类型与位置                                                                                                                                               | 依赖项   | 改造要点                                                                                                                                                                                                                                                                                                   |
| ------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ | -------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **2.1** | `ResourceData`（`crates/rspack_loader_runner/src/content.rs:134-159`）                                                                                       | 1.1, 1.2 | `resource_path` 迁为 `Option<InternedPath>`；`context: Option<String>` 迁为 `Option<InternedPath>`；审计 `new_with_path`、`set_resource` 与 `update_resource_data`，使常规文件路径走 `ResourceString::Derived` 按 `resource_path + query + fragment` 动态生成，避免写入 `ResourceString::Explicit(String)` |
| **2.2** | `Resolve`（`crates/rspack_core/src/options/resolve/mod.rs:31-135`）                                                                                          | 1.1, 1.2 | `modules: Option<Vec<String>>`、`roots: Option<Vec<String>>`、`Restriction::Path(String)` 迁为支持 `ProjectRoots` 的路径类型；补齐 `alias` 与 `fallback` 键（`L31`）中绝对路径的 re-root                                                                                                                   |
| **2.3** | `JsLoader`（`crates/rspack_binding_api/src/plugins/js_loader/resolver.rs:21-25`）与 `LoaderRunnerOptions`（`crates/rspack_loader_runner/src/cache.rs:5-13`） | 1.1      | `JsLoader.0` 从拼接 `Identifier` 拆为物理 `path: InternedPath` 与 `query: Option<Box<str>>`；`LoaderRunnerOptions.loader_name` 迁为 `InternedPath`（或可移植路径）                                                                                                                                         |
| **2.4** | `ContextOptions`（`crates/rspack_core/src/context_module.rs:169-188`）                                                                                       | 1.1, 1.3 | `context: String`（L181，必为绝对目录）迁为 `InternedPath`；`compiler_context` 已在 1.3 解决；`request: String`（L177）支持绝对路径。一次解锁 `ContextModule` 与全部 8 个 `ContextDependency`                                                                                                              |
| **2.5** | `BuildInfo` 附属字段（`crates/rspack_core/src/module.rs:267-332`）                                                                                           | 1.1      | `IsolatedDts.resource_path`（L268，Windows 跨盘符会回落绝对路径）迁为 `InternedPath`；审计 `value_dependencies`（L294）与 `OptimizationBailoutItem::Message`（`crates/rspack_core/src/module_graph/module.rs:11`）                                                                                         |
| **2.6** | `AsyncDependenciesBlock`（`crates/rspack_core/src/dependencies_block.rs:161-205`）                                                                           | 1.1, 1.4 | `parent` 与 `id` 随 1.4 自动可移植（仅需在 RSC 中对 `modifier = "server-entry=..."` 先做 `format_path`）；`request: Option<String>`（L167）在含绝对路径场景迁为可移植路径或 `InternedPath`                                                                                                                 |

#### Wave 3：核心 `NormalModule` 与关键解析依赖闭环（依赖 wave 2）

1. **3.1 `NormalModule::create_id`**：在 `crates/rspack_core/src/normal_module.rs:160-180` 接入 `ProjectRootTable`，对各 `loader` 路径与 `resource_data.path()` 调 `format_path` 生成 `<rootName>/rel/path` 形态的 `ModuleIdentifier`。
2. **3.2 `NormalModule.request` 与 `user_request`**：内存期维持物理路径，序列化省略标准派生串，反序列化由已还原的 `loaders`、`match_resource` 与 `resource_data` 重建；`after_resolve` 改写情形单独标记或逐段转译。
3. **3.3 核心内联绝对路径 `ConstDependency` 与专用依赖改造**：
   - `ImportMetaPlugin`（`crates/rspack_plugin_javascript/src/parser_plugin/import_meta_plugin.rs:228-284`）：`import.meta.url` 成员访问与 `{ url }` 解构改为携带 `InternedPath` 的专用 `Dependency`，在 `code_generation` 期生成 `file://` URL。
   - `CommonJsImportsParsePlugin`（`crates/rspack_plugin_javascript/src/parser_plugin/common_js_imports_parse_plugin.rs:484-546`）：3 处 `createRequire(...)` 参数替换改为携带 `InternedPath` 延迟到 codegen 生成。
   - `WorkerDependency`（`crates/rspack_plugin_javascript/src/dependency/worker/mod.rs:19-22`）：`new Worker(import.meta.url)` 写入的 `file:///abs/path` 改为结构化或 `InternedPath`。
   - `ImportMetaRscDependency`（`crates/rspack_plugin_javascript/src/dependency/esm/import_meta_rsc_dependency.rs:18-22`）：`importer: String` 迁为 `InternedPath` 与可选 `query`。
   - `CommonJsRequireDependency` 与 `RequireResolveDependency` 的 `resource_identifier`：创建期对 `context` 调用 `format_path`。

**Wave 3 里程碑验收**：标准 JS/TS + Asset + JSON + 原生 CSS + Dynamic Import + SWC/JS Loader + `import.meta.url` + Worker 项目在 E2E 搬迁测试中达到 `Compilation/modules` 全量 `reused`，且全库解码扫描无宿主根路径泄漏。

#### Wave 4：其余核心 `Module` 与常用内置插件（依赖 wave 2，3 条子线并行）

1. **4.1 `ContextModule` + 8 个 `ContextDependency` + `ContextElementDependency`**：`ContextModule::create_identifier` 接入 `format_path(options.resource)` 并结构化 `options.addon`；修复 8 个 `ContextDependency`（`crates/rspack_plugin_javascript/src/dependency/context/mod.rs:105`）与 `ContextElementDependency`（`crates/rspack_core/src/dependency/context_element_dependency.rs:19-40`）的 `resource_identifier` 构造。
2. **4.2 `ExtractCss`（`CssModule` 与 `CssDependency`）**：`crates/rspack_plugin_extract_css/src/css_module.rs:24-42` 与 `css_dependency.rs:11-28` 中 `_context` / `context` 迁为 `InternedPath`（含 `CssModule::need_build` 的 `_context` 比较），`identifier` 与 `identifier__` 走创建期 `format_path`，`source_map` 归一化 `sources` 与 `sourceRoot`。
3. **4.3 `RawModule`、`ExternalModule`、`DllModule`、`DelegatedModule`**：`RawModule.identifier` 与 `readable_identifier` 创建期调 `format_path`；处理 `ExternalModule`、`DllModule`（`entries`）与 `DelegatedModule`（`source_request`）中的绝对文件路径场景。

#### Wave 5：专项生态插件（依赖 wave 2，4 条子线相互独立并行）

1. **5.1 `LazyCompilation`**：`DependencyOptions`（`crates/rspack_plugin_lazy_compilation/src/dependency.rs:13-25`）迁出 `issuer` 与 `request`；`LazyCompilationProxyModule`（`module.rs:57-84`）把 `resource`、`client` 迁为 `InternedPath` 并同步处理 `ReservedExternalDependency` 与注入的 `CommonJsRequireDependency`。
2. **5.2 `Module Federation`**：`ConsumeOptions.import_resolved`、`ProvideSharedModule.request`、`ProvideSharedDependency.request`、`ProvideForSharedDependency.request` 迁为 `InternedPath`，同步处理 `ContainerEntryModule` 与 `FallbackModule` 的绝对 `exposes[].import` 与 `request`，各模块 `identifier` 与 `readable_identifier` 走创建期 `format_path`。
3. **5.3 `RSC`**：将共享类型 `ClientModuleImport.request`、`ClientModulesByServerEntry` 与 `CssImportsByServerEntry`（`crates/rspack_plugin_rsc/src/plugin_state.rs:16-27`）迁为 `InternedPath`，同步修复 `RscEntryModule` 与 `RscEntryDependency`；`RscEntryModule::create_identifier`（`rsc_entry_module.rs:421-460`）先调 `format_path` 再算 `{len}:` 前缀；改造 `ClientReferenceDependency`、`ImportEagerDependency` 与 `ActionEntryLoader`。
4. **5.4 `Rstest`**：7 处 `ConstDependency`（`crates/rspack_plugin_rstest/src/parser_plugin.rs:221-240` 的 `import.meta.{resolve, rstest, dirname, filename}`）改为携带 `InternedPath` 延迟到 codegen 生成；`RstestDynamicImportOriginDependency.origin_path`、`RstestRequireResolveOriginDependency.origin_path`、`MockModuleIdDependency.suffix` 与 `RstestImportDependency` 迁为 `InternedPath`。

#### Wave 6：长尾条件路径与异常路径收尾（不阻塞 wave 3 至 5 交付）

- 治理 30 余个普通依赖（如 `EntryDependency`、`LoaderImportDependency`、`ESMImport*`、`CssImportDependency` 等）在极少数外部生成或 `__dirname` 拼接场景出现的条件绝对 `request`。
- 治理 `SwcLoader` 原始 JSON 配置（`crates/rspack_loader_swc/src/options.rs:386` 中的 `jsc.baseUrl` 等路径）及 `AsInterned` 缓存键隔离。
- 收尾 `Diagnostic` / `ErrorData` 文本堆栈路径、`CachedConstDependency` 中的 `__resourceQuery` / `__resourceFragment`、以及 `node.__dirname = true` / `node.__filename = true` 的跨 OS 分隔符。

### 4.4 无需改造的干净类型清单

以下类型经代码核验确认不含文件系统路径或已在 codegen 延迟读取路径，无需迁移：

- **全部 6 个 `ParserAndGenerator`**：`JavaScriptParserAndGenerator`、`CssParserAndGenerator`、`AssetParserAndGenerator`、`JsonParserAndGenerator`、`AsyncWasmParserAndGenerator`、`RslibAssetParserAndGenerator`。
- **不进入 `ModuleBuildCache` 的 3 个 `Module`**：`SelfModule`、`ConcatenatedModule`、`TempModule`。
- **公共元数据结构体**：`BuildMeta`、`FactoryMeta`、`FactoryMetaStore`、`RscMeta`、`LoaderFilters`、`SourceSizeCache`、`FreezeLock`、`AssetBuildInfo`、`CssBuildInfo`、`CollectedTypeScriptInfo`。
- **9 个无路径 `Loader`**：`LightningCssLoader`、`ReactRefreshLoader`、`PreactRefreshLoader` 与 6 个测试 loader。
- **30 个路径无关 `Dependency`**：`RuntimeRequirementsDependency`、`StaticExportsDependency`、`TempDependency`、`AssetExportsDependency`、`CssIcssExportDependency`、`CssIcssSymbolDependency`、`ExternalBindingBailout`、`AMDDefineDependency`、`AMDExportsDependency`、`AMDRequireArrayDependency`、`AMDRequireDependency`、`LocalModuleDependency`、`UnsupportedDependency`、`CommonJsExportsDependency`、`CommonJsSelfReferenceDependency`、`ModuleDecoratorDependency`、`RequireEnsureDependency`、`RequireHeaderDependency`、`RequireMainDependency`、`RequireResolveHeaderDependency`、`ESMCompatibilityDependency`、`ESMExportHeaderDependency`、`ExternalModuleDependency`、`ImportMetaResolveHeaderDependency`、`ExportInfoDependency`、`ESMAcceptDependency`、`ModuleArgumentDependency`、`CreateScriptUrlDependency`、`JsonExportsDependency`、`ModulePathNameDependency`。

---

## 5. 验证策略与防回归门禁

1. **核心组件单测（Wave 0 与 Wave 1 同步交付）**：
   - `ProjectRootTable` 测试：多根最长组件前缀匹配、父子嵌套根、不同 `rootName` 指向同一物理或 canonical 路径时构造报错、macOS `/var` 别名、Windows `\\?\` 与盘符大小写、非法 `..` 相对路径还原拒绝、跨构建全局唯一根外路径去重告警。
   - `AsInternedPath` 测试：`rkyv` `Sharing` 与 `root_name` 共享体积去重、反序列化 `Pooling` 指针复用、缺失 `rootName` 返回 error 并使条目 miss、portable 模式拒绝非 UTF-8 `Raw` 字节。
   - `FileSystemInfo` 测试：验证含相对与绝对 symlink 目录在搬迁前后的 `context_hash` 一致性。
2. **E2E 目录搬迁命中率测试（Wave 0 建骨架，Wave 3 验收变绿）**：
   - 构建多入口测试项目（覆盖普通 JS/TS、dynamic import、SWC/JS Loader、`import.meta.url`、Worker、pnpm 风格外部根与软链接）。
   - 使用 `fs.rename` 将项目目录、外部根与缓存目录整体搬迁至不同目录深度，修改其中 1 个无关模块或完全不改，重新执行构建。
   - 断言构建产物字节级一致，**并且** `Stats.toJson({ cache: true })` 中 `Compilation/modules` 的 `reused` 计数与预期未修改模块数完全匹配，防止出现“看似构建成功、实则缓存全量未命中”的假绿。
3. **全库解码态路径扫描测试（防回归门禁）**：
   - 在上述冷构建落盘后，通过测试工具遍历 `TurboDatabase` 中 `validator` 与 `cache` 两个 column family 的全部 key，并将每条 value 经 `rkyv` 解码（或以底层 raw bytes 扫查解码后文本），断言其中绝对不包含宿主机项目根路径与外部根路径字节串，覆盖 Parcel v2 曾漏测的压缩数据块盲区。

---

## 6. 否决的备选方案与权衡

1. **否决在 `CacheableContext` 上新增 `get_logger`、`report_external_path`、`reject_external_paths_on_decode` 以及 `CacheableLogger`**：将 `ProjectRootTable` 置于 `rspack_core` 直接复用 `InfrastructureLogger` 与内置去重 `DashSet`，把 `CacheableContext` 压缩为单方法 `project_roots()`，减少抽象层与跨 crate trait 样板。
2. **否决 `PortablePathPayload` 4 变体设计**：移除 `reject_external_paths_on_decode` 后，非 portable 模式、相对路径与根外路径的反序列化行为一致（均原样还原），`Raw` 与 `Rooted` 2 个变体已完备，降低序列化分支与格式体积。
3. **否决首期把全局 `ModuleIdentifier` 改造成 6 变体结构化枚举与引用计数 `Clone`**：全库存在 778 处 `ModuleIdentifier` 引用与 683 处 `IdentifierMap`/`Set`，直接改动所有权与结构体定义会显著拉长改造周期。采用创建期格式化 `<rootName>/rel/path` 保持 `Copy` 8 字节布局，可在不阻塞一期交付的前提下随时在后续独立演进结构化 `ModuleIdentifier`。
4. **否决首期新增 `PortableKeyEncode` trait 并把 `CacheKey` 改为二进制编码**：创建期完成 `ModuleIdentifier` re-root 后，现有字符串 `CacheKey(Arc<str>)` 在 `ModuleBuildCache` 与 `CodeGeneration` 中天然具备可移植性，避免为单一阶段引入冗余协议。
5. **否决保留单根 `../` `PortablePath` 或 `PortableString` 正则替换**：单根 `../` 在目录深度变化与多根包管理器下必然出错，正则替换存在空格、特殊字符与 `<project>/src/` 误匹配缺陷，两套遗留机制均在本次方案中淘汰或旁路。

---

## 7. 二期演进范围

在第一期 `ModuleBuildCache` 与 `CacheValidator` 落地稳定后，后续阶段按以下顺序扩展全链路便携性：

1. **`Compilation/codeGeneration`**：随着第一期 `ModuleIdentifier`、内联绝对路径 `ConstDependency` 与 `NormalModule` 迁移到位，该阶段大部分条目将直接可用；需额外审计 `CodeGenerationDataChunkInitFragments` 等 `CodeGenerationDataItem` 实现中的路径残留。
2. **`ResolverCache`**（`crates/rspack_core/src/resolver/resolver_cache.rs:75-82`、`resolver_impl.rs:130-163`）：将 `FxHasher` 替换为跨平台一致的 `Xxhash64`，在计算 `options_key` 与缓存 lookup key 前通过 `ProjectRootTable` 对 `Resolve` 选项路径、`path` 与绝对 `request` 做 re-root。
3. **`LoaderCache`**（`crates/rspack_core/src/loader/loader_cache.rs`、`new_cache/loader_cache.rs:19-153`）：
   - 按 `portable` 与 `ProjectRootTable` 隔离 `PERSISTENT_LOADER_CACHES` 全局单例并接入 `CacheCodec`。
   - 对 `LoaderCacheEntry.source_map`（落盘时位于 `contextify_source_map` 之前）通过 `ProjectRootTable` 归一化 `sources` 与 `file` 路径。
   - 为 `Snapshot::fingerprint`、`loader_cache_key` 与 `loader_cache_etag` 中的 `InternedPath` 与 `loader_name` 接入 `ProjectRootTable` re-root 后再哈希，并界定 `options_cache_key` 的路径处理边界。
4. **`BoxSource` 多根 source map**（`crates/rspack_sources/src/cacheable.rs:22-193`、`crates/rspack_cacheable/src/with/as_preset/rspack_sources/mod.rs`）：为 `AsPreset` 补齐 `Sharing` / `Pooling` bound，使 `SourceMapSource` 与 `OriginalSource` 中的源码路径在跨根场景同样走 `ProjectRoots` 转换。
5. **默认根自动探测与 `ModuleIdentifier` 长期演进**：落地 lockfile 与 workspace 根自动探测、pnpm GVS 自动注册，以及在需要进一步消除字符串拼接时把 `ModuleIdentifier` 演进为结构化内部表示。
