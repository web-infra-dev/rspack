# RFC · Rspack newCache 可移植缓存

让同一个项目在不同绝对目录下复用 newCache 的持久化模块构建结果。先把 `ModuleBuildCache` 读写链路上的路径字段按依赖顺序迁移到 `InternedPath`，再验证跨 checkout 复用。`compilation.project_root_table` 统一提供路径的 re-root 规则。`ModuleIdentifier` 在创建时对组成标识的路径做 re-root，再拼成现有的字符串标识。其他调用点在生成快照摘要或归档独立路径字段时使用同一根表。恢复时用读取端的根表还原归档中的文件路径，模块标识直接复用归档中的字符串。

## 范围

首版覆盖 `ModuleBuildCache` 的持久化 key、value、条目快照，以及它依赖的全局构建依赖 validator。resolver、loader、codegen、devtool 和 minimizer 各自的缓存条目沿用现有读写规则，后续再迁移。Cache 和 Incremental 仍独立配置。[缓存与增量编译约定](.agents/CACHE_AND_INCREMENTAL.md#L24-L43)

迁移期间模块缓存照常写入。尚未完成路径迁移的字段可以保留原表示。每批迁移验证同目录读写，等完整读写链路收口后再验收目录搬迁。

首版验收使用同一 OS 和架构、相同的 Rspack native build、兼容的 Node、等价的有效构建配置和对应的依赖布局。A 关闭 compiler 后导出缓存。B 在不同路径独立安装依赖，只导入缓存，且 A 的原路径不可用。B 要实际复用模块，产物要与 B 的冷构建一致。

## 配置

在 newCache 的 `cache.type: 'persistent'` 配置中，使用命名对象配置根。对象的 key 是持久化使用的逻辑名称，value 是当前 checkout 的绝对目录。A 和 B 可以为同一个名称配置不同的地址。

```ts
export default {
  experiments: { newCache: true },
  cache: {
    type: 'persistent',
    portable: {
      projectRoots: {
        project: '/workspace/checkout',
        pnpm: '/mnt/pnpm/global-virtual-store',
        ui: '/workspace/linked-ui',
      },
    },
  },
};
```

- 开发阶段 `projectRoots` 默认 `{}`，只采用手动配置。没有生效的根时走普通 newCache 磁盘读写，无需做 portable 模式的快照选项检查，也无根外路径告警。legacy cache 的 `portable: true | false` 保持现有语义。[当前配置类型](packages/rspack/src/config/types.ts#L2243) · [legacy 单根上下文](crates/rspack_core/src/legacy_cache/persistent/mod.rs#L55)
- `project` 是主项目根的约定名称。后续可以从 lockfile 所在目录发现 `project`。首版先验收手配根。
- `pnpm` 应指向 resolver 实际使用的 global virtual store 路径。`npm link` 可以为项目外链接目标设置独立的名称。根映射用于缓存中的路径身份，文件访问和模块解析沿用现有规则。

### 构建 `ProjectRootTable`

每个 compiler 按配置建立 `ProjectRootTable`，由 `compilation.project_root_table` 持有同一张表。根映射在构建期间保持固定，表同时持有 logger 和根外路径告警的去重状态。模块工厂、快照和缓存读写复用这张表。只拿到 `BuildContext` 的生产者通过该上下文访问同一张表，早于 compilation 初始化的全局 validator 也复用该表。表保留逻辑名称、配置路径和用于重叠检查的 canonical 路径。按以下规则计算生效的根。

1. 检查配置项的绝对目录。不存在的根告警并移除。若全部被移除，按空根表处理。
2. 按路径组件检查重叠，canonical 路径用于发现同一物理目录或其祖先。重叠时告警，列出相关根、保留的根和移除的根。保留**已经配置且覆盖其他根的最短祖先根**。`/repo` 和 `/repo/store` 保留 `/repo`。`/repo/a` 和 `/repo/b` 都保留。
3. 多个名称指向同一物理目录时，优先保留 `project`，否则按名称排序保留第一个。结果与对象声明顺序无关。
4. 编码和还原使用生效根的配置路径拼写。`project: /work/link` 指向 `/disk/repo` 时，`Rooted("project", "src/a.js")` 还原为 `/work/link/src/a.js`。如果 resolver 产出 `/disk/repo/src/a.js`，则用这个地址匹配根。没有匹配时保存为 `External`。

新增根时，未受影响的旧引用继续有效。删除或重命名根，以及新增祖先根挤掉现有子根，会使受影响的模块在创建时生成不同的标识和查找 key。归档的文件路径遇到未知根名时按条目解码失败处理。若该路径在 validator 中，沿用全局验证失败处理。根集合变化本身无需触发全量失效。

## 路径 re-root、归档与持久化哈希

`InternedPath` 保存运行时路径。标识、摘要和归档分别在需要路径身份时调用同一个 `ProjectRootTable`，得到以下结果。

```text
Rooted { root_name, relative_path }
External { absolute_path }
```

- **Re-root。** 先按原调用点的语义得到绝对路径，再按组件匹配根。比如 `/repo/packages/app` 下的 `../shared/a.js` 解析为 `/repo/packages/shared/a.js`，有 `project: /repo` 时得到 `Rooted("project", "packages/shared/a.js")`。经过 symlink 的路径由现有 resolver 或文件系统逻辑处理。根表无需逐路径 `realpath`，因此也可以表示根下尚未创建的依赖。相对模块 specifier、URL 和虚拟标识继续按各自含义处理。
- **根外路径。** 生效根表非空时，re-root 遇到根外绝对路径就返回 `External`，保留原路径并照常参与标识、哈希或归档。根表收集各调用点遇到的 External 路径，按 compiler 对绝对路径去重。首次遇到时由 `compilation.project_root_table` 持有的 logger 调用 `warn`，后续重复遇到同一路径共用去重状态。因此仅创建模块标识也可以记录告警，无需等待缓存写入。缺失根和重叠根仍在建表时告警。
- **文件路径解码。** 找到 `root_name` 后，将合法的相对尾部拼到当前根，再 intern。空尾部表示根本身。`External` 恢复原绝对路径。归档用明确的 variant 和字段边界，解码拒绝绝对前缀、越界路径及其他非法尾部。未知根名或非法值按条目解码失败或 miss 处理。若失败发生在 validator，沿用现有数据库验证失败路径。[条目 restore](crates/rspack_core/src/new_cache/file_cache_strategy.rs#L273) · [DB 校验](crates/rspack_core/src/new_cache/file_cache_strategy.rs#L128)
- **持久化哈希。** 在生成 key 或校验摘要的调用点显式使用 `ProjectRootTable`。`Rooted` 只 hash variant、根名和相对路径。`External` 用独立 variant 加原路径。A 和 B 的 `project` 分别是 `/workspace/checkout` 和 `/ci/job-17/checkout` 时，两边的 `src/index.js` 得到同一逻辑身份及摘要。`InternedPath` 的普通 `Hash` 仍表示进程内的路径身份。[现有 `InternedPath::hash`](crates/rspack_paths/src/lib.rs#L289)

归档独立路径字段时，`AsInternedPath` 从归档上下文访问同一张根表，调用 re-root 并保留归档内共享。路径作为 map 或 set 的 key 时，恢复后应能用当前 `InternedPath` 正常查找。首版只给 `ModuleBuildCache` 和全局 validator 的持久化读写传递根表。当前 compiler 的缓存消费者共用 codec，因此接入点要按条目用途选择上下文，同一选择贯穿排队写入、异步 flush 和读取。无根表的消费者沿用现有编码。[共享 codec](crates/rspack_core/src/new_cache/mod.rs#L62) · [归档上下文](crates/rspack_cacheable/src/context.rs#L13) · [路径归档](crates/rspack_paths/src/cacheable.rs#L37) · [异步写入](crates/rspack_core/src/new_cache/file_cache_strategy.rs#L347)

## `ModuleBuildCache` 的身份迁移

`ModuleIdentifier` 继续使用现有的 `Identifier` 字符串类型。`ModuleBuildCache` 沿用 `identifier.as_str()` 读写 key，并保存完整的 `ModuleRef`。模块图、集合、依赖引用和诊断字段沿用同一个标识类型。迁移集中在标识的生产者，按模块类型逐步接入，尚未迁移的模块继续用原表示读写。[标识类型](crates/rspack_core/src/module.rs#L710) · [模块读取](crates/rspack_core/src/compilation/build_module_graph/module_build_cache.rs#L38) · [模块写入](crates/rspack_core/src/compilation/build_module_graph/module_build_cache.rs#L134)

1. **创建标识。** 在工厂或模块构造点，基于 hook 修改后的有效请求和实际组成字段构造标识。先用 `compilation.project_root_table` 对其中已解析为绝对路径的 `InternedPath` 做 re-root，再拼成字符串。普通模块的文件路径包括 resource、match resource 和 loader 路径，ContextModule 包括扫描目录及标识中的 loader 路径。保留 loader 顺序、query、fragment、module type、layer 和适用的 Wasm import phase。`Rooted` 的字符串片段只包含逻辑根名与相对尾部，`External` 包含原绝对路径。标记和字段边界必须可区分，根名、路径或其他片段里的分隔符须可无歧义编码。生效根表为空时沿用原标识拼接。由模块标识派生的标识和哈希直接使用这个字符串。[标识构造](crates/rspack_core/src/normal_module.rs#L160) · [ContextModule 标识](crates/rspack_core/src/context_module.rs#L1612)
2. **保留本机路径。** 文件访问、resolver、loader 和可读路径仍从 `ResourceData`、context、请求和其他明确的文件字段取值。`NormalModule.request()` 目前可以在省略请求字段时回退到 `id`，portable 模式下只有两者完全相同时才可复用。其他依赖标识字符串取得物理路径的调用点也迁到显式字段。JS `module.identifier()` 和 stats 的标识字段仍是字符串，在 portable 模式下返回新的标识值。[工厂请求](crates/rspack_core/src/normal_module_factory.rs#L405) · [`NormalModule.request()`](crates/rspack_core/src/normal_module.rs#L261)
3. **存储与恢复。** newCache 将已经生成的标识作为字符串原样保存，value 中的模块 id 与关联引用沿用这份字符串。A 和 B 只要逻辑根名、相对路径及其他标识片段等价，就会在创建模块时得到相同的 key。恢复时用 B 的根表还原独立路径字段，归档中的 id 及引用直接进入 B 的模块图。验收时同时核对 B 恢复与冷构建的标识及引用查找，并通过 `buildModule` 执行次数确认模块实际复用。

## 快照与失效规则

### 启用 `timestamp + hash`

生效根表非空时，`ModuleBuildCache` 和全局 validator 实际使用的 snapshot 策略必须同时启用 `timestamp` 和 `hash`。缺省项补为 `true`。用户显式将其中一项设为 `false` 时，报配置错误并指出冲突的字段。判断是否应用这个规则时使用生效根表，需能区分用户显式值和现有默认值。当前调用点包括模块、ContextModule 和构建依赖快照。其他消费者沿用各自的策略。[默认配置](packages/rspack/src/config/defaults.ts#L262) · [普通模块](crates/rspack_core/src/normal_module.rs#L347) · [ContextModule](crates/rspack_core/src/context_module.rs#L313) · [validator](crates/rspack_core/src/new_cache/validator.rs#L157)

首版沿用现有 `timestamp + hash` 比较顺序。时间戳匹配时仍可走快路径，否则按现有逻辑比较内容 hash。首版覆盖通常的内容变化。同 mtime、不同内容的情况保留为现有策略的边界，后续有实际问题再调整。`managedPaths`、`immutablePaths` 和 `unmanagedPaths` 维持现有语义。若外部链接包需要逐文件验证，可以按现有方式设为 unmanaged。[时间戳快路径](crates/rspack_core/src/new_cache/snapshot/file_system_info.rs#L946)

### 路径摘要在计算时 re-root

快照恢复后，`FileSystemInfo` 使用 B 的实际路径执行 I/O。生成需要跨 checkout 比较的摘要时，先通过根表转换路径再 hash。现有目录快照会把 symlink 绝对目标纳入摘要，这里需要改成对解析后目标的 `Rooted` 或 `External` 身份求摘要。快照路径集合的编码和摘要的生成都要迁移。已算好的摘要无法在序列化时重新定位。首版采用现有快照依赖收集方式。[快照字段](crates/rspack_core/src/new_cache/snapshot/mod.rs#L72) · [symlink 目标摘要](crates/rspack_core/src/new_cache/snapshot/file_system_info.rs#L748)

### 配置和用户输出沿用现有契约

对 A、B 等价的构建配置验证搬迁。首版继续使用模块校验和构建依赖 validator，无需为搬迁另行比较整套模块工厂决策。用户把配置文件及其依赖加入 `cache.buildDependencies`。环境变量等非文件输入改变有效配置时，用户用 `cache.version` 使旧缓存失效。继续沿用现有 DB 位置、命名空间和失效处理。[模块校验](crates/rspack_core/src/normal_module.rs#L428) · [全局校验](crates/rspack_core/src/new_cache/validator.rs#L93) · [持久化格式约定](.agents/CACHE_AND_INCREMENTAL.md#L118-L130)

模块执行过 loader 不影响它是否写入或参与跨根复用。用户通过 loader 或插件主动让产物依赖物理位置时，需要自行处理这个依赖，并在发布文档中明确说明。例如 loader 把 `SHA-256(this.resourcePath)` 写到 bundle，两地输出会不同，产物中也没有可重写的根路径字符串。RFC 覆盖 Rspack 知道如何解释的路径字段。用户提供的任意输出仍按原样缓存。

## 路径字段迁移批次

以 `ModuleBuildCache` 写入的 `ModuleRef` 为盘点入口，也检查恢复后重新进入模块图和依赖解析的字段。`BuildInfo.dependencies` 的 `file`、`context`、`missing`、`build` 集合、validator 的两个构建依赖集合，以及 `Snapshot` 的路径 map 和 set 已使用 `InternedPath`。它们在根表接入后验证归档往返。目录快照中由路径算出的摘要仍需单独迁移。[模块归档入口](crates/rspack_core/src/compilation/build_module_graph/module_build_cache.rs#L134) · [恢复后的依赖注册](crates/rspack_core/src/compilation/build_module_graph/graph_updater/repair/build.rs#L138-L168) · [依赖集合](crates/rspack_loader_runner/src/context.rs#L36-L43) · [validator](crates/rspack_core/src/new_cache/validator.rs#L12-L20) · [快照](crates/rspack_core/src/new_cache/snapshot/mod.rs#L72-L87)

### 1. 资源路径和独立的文件路径字段

第一批只改 `ResourceData.resource_path`，从 `Option<Utf8PathBuf>` 改成 `Option<InternedPath>`。构造和更新资源时 intern，`path()` 仍返回 `Option<&Utf8Path>`。同一个字段迁移同时覆盖普通资源和 `NormalModule.match_resource` 中的路径。`resolver::Resource.path` 可以继续由现有接口提供，在转换成 `ResourceData` 时 intern。用同目录持久化恢复检查 resource path、query、fragment 和 match resource 行为。资源字符串在第 4 批随复合请求处理。[`ResourceData`](crates/rspack_loader_runner/src/content.rs#L132-L151) · [getter 和 setter](crates/rspack_loader_runner/src/content.rs#L251-L265) · [resolver 转换](crates/rspack_core/src/resolver/mod.rs#L91-L97)

`DescriptionData.path` 和 `Diagnostic.file` 可各自独立迁移。前者保留各构造入口当前提供的路径语义，`from_package_json` 目前传入的是 package 目录。后者只迁明确的文件字段，`Diagnostic.module_identifier` 留到身份批次，诊断消息和堆栈保留文本。分别检查 `descriptionData` 规则仍能读取包元数据、诊断仍指向同一文件。[`DescriptionData` 构造](crates/rspack_loader_runner/src/content.rs#L387-L404) · [`Diagnostic`](crates/rspack_error/src/diagnostic.rs#L11-L23)

### 2. 区分文件系统 context 与其他上下文

`NormalModule.context` 依赖 `Context`，`Context` 又可由 `ResourceData.context`、资源目录或协议资源推导。先在产生 context 的地方区分文件系统目录、协议上下文和空值，再让文件系统目录分支使用 `InternedPath`。保留 URL context 的文本语义和现有绑定读取接口，例如 HTTP 重定向后的 context。随后迁移 `ContextModuleOptions.resource`、`ContextOptions.context` 和 `compiler_context` 中明确用于定位文件的部分，保留相对请求的现有解析基准。验证文件相对解析、协议 context 和 `ContextModule` 的文件枚举行为。[`Context` 表示](crates/rspack_core/src/options/context.rs#L14-L32) · [context 推导](crates/rspack_core/src/options/context.rs#L132-L165) · [`ContextModule` 选项](crates/rspack_core/src/context_module.rs#L167-L185) · [扫描资源](crates/rspack_core/src/context_module.rs#L239-L250)

### 3. 在 loader 标识拼接前保留路径

在 JS loader resolver 仍分别持有已解析路径和请求后缀时，保留 `InternedPath` 与 query、fragment 等组成部分，再按当前行为生成 `JsLoader` 的字符串标识。保留显式 query 优先和 Windows 给 Node loader 的路径拼写。`builtin:`、虚拟 loader 名和组合 loader 需按来源区分，不能整串作为文件路径。同步盘点写入 `NormalModule.loader_options` 的 `loader_name`，只迁其实际是文件路径的分支。`JsLoader` 的构建依赖已经是 `Vec<InternedPath>`。验证显式 query、alias 自带 query、inline loader 和内置 loader 的同目录恢复。这里迁 loader 在模块条目中的数据，loader cache 的 key 和 etag 仍按其现有规则处理。[`JsLoader` 字段](crates/rspack_binding_api/src/plugins/js_loader/resolver.rs#L19-L38) · [loader 标识生成](crates/rspack_binding_api/src/plugins/js_loader/resolver.rs#L99-L149) · [模块 loader 选项](crates/rspack_core/src/normal_module_factory.rs#L785-L800)

### 4. 用已迁移字段组装请求与依赖

普通模块在第 1–3 批的组成字段可用后，处理 `ResourceString::Explicit` 的文件资源分支，以及 `NormalModule.request`、`user_request`、`raw_request` 中由 Rspack 解释的路径片段。以工厂构造时的资源和 loader 数据为来源，区分文件路径、相对 specifier、包名和协议。保留请求字符串原有的分隔符、顺序、转义和可见行为。工厂 hook 可以修改 request，因此在 hook 接收修改的边界同步结构与字符串，不能在恢复时无条件用最初的 resolver 结果覆盖修改。[资源字符串](crates/rspack_loader_runner/src/content.rs#L153-L199) · [loader 链拼接](crates/rspack_core/src/normal_module_factory.rs#L515-L524) · [工厂 hook 与构造](crates/rspack_core/src/normal_module_factory.rs#L601-L655) · [绑定回写](crates/rspack_binding_api/src/normal_module_factory.rs#L69)

ContextModule 在第 2–3 批之后可独立推进。先迁 `addon` 中的 loader 路径和随 `ContextModuleOptions` 持久化的 `Resolve` 中被解释成文件路径的字段，例如绝对 alias/fallback、roots、`Restriction::Path`、tsconfig 路径，以及 `modules` 的绝对目录分支。保留模块名、相对解析语义、模式和正则。再迁 `ContextElementDependency` 的 context 及 `resource_identifier` 中的资源路径。相对扫描请求和暴露给用户的 map key 保留其当前含义。验证 query、目录枚举以及新增或删除匹配文件后的失效。[`ContextModuleOptions`](crates/rspack_core/src/context_module.rs#L239-L250) · [`Resolve`](crates/rspack_core/src/options/resolve/mod.rs#L82-L145) · [tsconfig](crates/rspack_core/src/options/resolve/mod.rs#L147-L182) · [元素依赖构造](crates/rspack_core/src/context_module_factory.rs#L594-L625)

### 5. 在构造时迁移模块标识与剩余路径

复合请求的路径片段可从源字段取得后，在 NormalModule 和 ContextModule 创建 `ModuleIdentifier` 时使用 `compilation.project_root_table` 做 re-root。store、lookup、value 中的 id、依赖引用和 `Diagnostic.module_identifier` 共用生成的字符串。检查回读后这些引用能在当前模块图中查到。随后按实际进入 `ModuleBuildCache` 的类型盘点其他模块和嵌套字段。例如 LazyCompilationProxyModule 的 `resource` 和依赖请求，Extract CSS 模块从 `CssDependency` 取得的 context 和 identifier，以及 `BuildInfo.isolated_dts.resource_path`。分别追踪路径来源。Rspack 负责解释的 source map 路径元数据也在这一批清点，按其构造语义处理。用户代码、任意 loader 文本和输出资产名保留各自原有的语义。[ContextModule 标识](crates/rspack_core/src/context_module.rs#L1609-L1662) · [Lazy 模块](crates/rspack_plugin_lazy_compilation/src/module.rs#L55-L83) · [Extract CSS 模块](crates/rspack_plugin_extract_css/src/css_module.rs#L24-L67) · [声明文件元数据](crates/rspack_core/src/module.rs#L266-L271) · [源码对象构造](crates/rspack_core/src/normal_module.rs#L974-L1005)

盘点时同时标出这些字段进入的持久化摘要，在相应摘要生成点使用同一根表。已有 `InternedPath` 输入的目录快照摘要可以与第 1–3 批并行推进。[现有路径摘要](crates/rspack_core/src/new_cache/snapshot/file_system_info.rs#L748-L768)

### 每批检查

每批先构建相关产物，再在同目录用新建的 compiler 从磁盘读取缓存，确认模块实际复用。普通模块可先跑 `newCacheCases/make/module-owned-dependencies-persistent`，并用 `configCases/module-variables/resource-query`、`configCases/module/match-resource` 或 `configCases/module/lazy-description-data` 检查对应公开行为。ContextModule 可用 `newCacheCases/make/context-resource-query` 和 `newCacheCases/snapshot/context-module-invalidation`。后续按实际触及的字段选用例。清单记下源字段、解释路径的生产者、归档或哈希消费者，以及当前恢复行为。确认所有在范围内的路径都能从生产者追到恢复端后，再跑 A → B 验收。[现有测试入口](tests/rspack-test/NewCache.test.mjs#L4) · [构建和测试命令](.agents/DEVELOPMENT.md#build)

## 实施顺序与验收

| 阶段                 | 变更                                                                                                                            | 验证                                                                                                                                                         |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 1 · 路径字段         | 盘点 `ModuleBuildCache` 和 validator 的 key、value、依赖及摘要。按依赖先后把资源路径等明确的文件路径字段迁移到 `InternedPath`。 | 每批验证同目录缓存读写和现有失效行为，未迁移字段照常存储。                                                                                                   |
| 2 · 根表和归档       | 接入配置、共享根表和 logger。将已迁移的独立路径字段接到归档上下文。                                                             | 验证多根、`..`、缺失根、重叠根、symlink 拼写、`External` 原样恢复、未知根 miss，以及空根表下的普通缓存。                                                     |
| 3 · 标识与校验       | 在构造模块标识、计算快照摘要时使用同一根表，继续使用字符串 key，接入 `timestamp + hash` 规则。                                  | 验证不同 checkout 的等价路径生成相同 ID，各组成片段的分隔符不会造成碰撞，文件请求仍指向本机路径。验证标识构造可以触发根外告警，并与摘要及归档共用去重。      |
| 4 · 跨 checkout 验收 | 迁移清单收口后，用独立进程跑 A → B 缓存恢复。                                                                                   | B 实际复用模块，恢复后的标识、关联引用和产物与 B 冷构建等价。改变已跟踪输入、链接目标、配置的构建依赖集合或 `cache.version` 后，检查相应缓存按现有规则失效。 |

跨 checkout 验收记录 A 冷构建、A 原目录复用、B 拷贝恢复和 B 冷构建。测试只复制完成 flush 的缓存，不复制 `dist`。观察通过校验后的模块复用和实际 `buildModule` 执行次数。可复用 `newCacheCases` 验证普通读写和失效，需要直接驱动 compiler、关闭和拷贝 DB 时用现有 `compilerCases` runner。测试前按仓库约定构建相关产物。[newCache runner](tests/rspack-test/NewCache.test.mjs#L4) · [开发命令](.agents/DEVELOPMENT.md#build)

后续分别推进其他 newCache scope 和 lockfile 自动发现。首次验收以 `ModuleBuildCache` 的完整路径链路为边界。

## 调研依据

Rspack 调研基线为 `b6b5d553209331cc679a917806387e826a6b7e39`。原型 `origin/feat-portable-cache-rooted-path` 已探索命名根、`RootedPath` 和 snapshot 迁移。`origin/feat/portable-cache-7-general-relocation` 中有对照 B 冷构建的回归用例。实现时可复用这些证据和用例，接口与失效语义以本 RFC 为准。[根表原型](https://github.com/web-infra-dev/rspack/commit/05ad10afd8) · [快照原型](https://github.com/web-infra-dev/rspack/commit/4233a82273) · [搬迁回归](https://github.com/web-infra-dev/rspack/commit/a56f748241)

- **Turbopack** 把文件系统身份和相对路径组合为 `FileSystemPath`，通过项目容器取得当前物理根。额外根有显式名称。其生产回归测试整体搬迁工作区和依赖，用实际 task 执行次数及构建结果判断复用。Rspack 的验收增加了只恢复 DB、在 B 重新安装依赖的条件。调研核对了源码和测试断言。[路径结构](https://github.com/vercel/next.js/blob/a61b596a87088ead8a7b49be64e871ddd413921f/turbopack/crates/turbo-tasks-fs/src/path.rs#L25) · [项目根操作](https://github.com/vercel/next.js/blob/a61b596a87088ead8a7b49be64e871ddd413921f/crates/next-api/src/project.rs#L565) · [搬迁回归](https://github.com/vercel/next.js/commit/bd04a62bb7f46a76a65dbc9d5c10f8ba113aeeca)
- **Parcel v2** 在计算缓存身份前用单根 `ProjectPath` 表示项目内路径，项目外路径保留绝对地址。持久化 request graph 恢复还验证 watcher snapshot、env 和 option。此次未验证 watcher backend 的跨目录行为。[ProjectPath](https://github.com/parcel-bundler/parcel/blob/59484858a1a0bcbb71f74088956bb437a2db6505/packages/core/core/src/projectPath.js#L6-L69) · [恢复校验](https://github.com/parcel-bundler/parcel/blob/59484858a1a0bcbb71f74088956bb437a2db6505/packages/core/core/src/RequestTracker.js#L1435-L1482)
- **webpack** 的 `portableRecords` 对 records 中的模块标识做相对化。filesystem cache 则持久化 pack 和构建依赖快照，快照直接归档路径 map。这两个机制的路径处理边界不同。[portable records](https://github.com/webpack/webpack/blob/d9165100217b0038c0d1dae6c38223fee66d54eb/lib/ids/RecordIdsPlugin.js#L68-L79) · [snapshot](https://github.com/webpack/webpack/blob/d9165100217b0038c0d1dae6c38223fee66d54eb/lib/fs/FileSystemInfo.js#L572-L587)

本地行为基线使用当时工作区已有的 JS 和 Darwin arm64 binding。每种 `portable` 布尔配置各运行一轮，只有一个 JS 模块，关闭 incremental 和其他 newCache scope。A 冷、A warm、B 拷贝恢复、B warm、B 冷的 `buildModule` 触发次数均为 `1, 0, 1, 0, 1`。两种配置下 B 拷贝恢复产物都和各自的 B 冷构建一致。该实验验证了现有行为和观察方法。用户路径敏感输出的反例也用该工作区构建产物验证过。RFC 对应的实现尚待验证。
