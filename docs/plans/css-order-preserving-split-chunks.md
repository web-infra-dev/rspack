# Order-Preserving CSS SplitChunks design

> Related context:
>
> - Discussion [#18278](https://github.com/web-infra-dev/rspack/discussions/18278) (Native CSS conditional `@import` explosion and CSS `splitChunks` limitations)
> - PR [#17857](https://github.com/web-infra-dev/rspack/pull/17857) (Removal of experimental `CssChunkingPlugin`)
> - Repro test: `tests/rspack-test/configCases/split-chunks/css-at-import-order/`

---

## 1. 背景与现状实测

### 1.1 JS 与 CSS 在 `splitChunks` 上的根本模型差异

现有的 `SplitChunksPlugin` 是围绕 **JS / ESM 模型**设计的：

| 维度                 | JS / ESM                                                  | CSS (`exportType: "link"`)                                                                          |
| -------------------- | --------------------------------------------------------- | --------------------------------------------------------------------------------------------------- |
| **Chunk 角色**       | 传输容器（只注册 `__webpack_modules__`，加载 ≠ 执行）     | **加载即生效**，DOM 中 `<link>` 的先后顺序直接决定层叠优先级                                        |
| **拆包对顺序的影响** | 无影响（执行顺序完全由 `__webpack_require__` 调用栈控制） | **直接破坏顺序**（把中间 `@import` 抽到共享 chunk 并 `insert_chunk` 到原 chunk 前面会反转层叠顺序） |
| **模块体积统计**     | 每个 JS 模块独立计算 `size()`                             | CSS 模块的 `size()` 仅计算单文件自身源码长度，不包含其 `@import` 依赖子树的真实体积                 |

### 1.2 常见业务 CSS 在四条主流管线下的实测结果

考察最常见的业务入口 CSS：

```css
/* app.css */
@import './tailwind.css';
@import 'ui-lib/library.css'; /* 或本地 ./library.css */
@import './theme.css';

.marker-app {
  color: black;
}
```

期望加载顺序始终为：**`tailwind → library → theme → app`**。

对 **Rspack Builtin CSS**、**Webpack 5.112.2 (`experiments.css`)**、**Rspack + `css-loader@7.1.5` + `CssExtractRspackPlugin`**、**Webpack 5.112.2 + `css-loader@7.1.5` + `mini-css-extract-plugin@2.9.2`** 四条管线分别执行实测（Rspack 侧已固化到 `tests/rspack-test/configCases/split-chunks/css-at-import-order/`），**四条管线的产出顺序完全一致，且所有乱序场景均为 `0 warning` 静默破坏**：

| #   | `splitChunks` 配置 / 场景                                                                | Rspack Builtin CSS                                                                                 | Webpack 5.112.2 Builtin CSS                                | Rspack + `css-loader` + `CssExtractRspackPlugin` | Webpack 5.112.2 + `css-loader` + `MiniCssExtractPlugin` | Warning |
| --- | ---------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------- | ---------------------------------------------------------- | ------------------------------------------------ | ------------------------------------------------------- | ------- |
| 0   | `splitChunks: false`（对照组）                                                           | ✅ `tailwind → library → theme → app`                                                              | ✅ `tailwind → library → theme → app`                      | ✅ `tailwind → library → theme → app`            | ✅ `tailwind → library → theme → app`                   | 0       |
| 1   | **默认 `production`（零配置）**：异步路由 + `node_modules` 中 `library.css`              | ❌ `library → tailwind → theme → app`                                                              | ❌ `library → tailwind → theme → app`                      | ❌ `library → tailwind → theme → app`            | ❌ `library → tailwind → theme → app`                   | **0**   |
| 2   | **`splitChunks: { chunks: "all" }`**（初始入口拆 vendor）                                | ❌ `library → tailwind → theme → app`                                                              | ❌ `library → tailwind → theme → app`                      | ❌ `library → tailwind → theme → app`            | ❌ `library → tailwind → theme → app`                   | **0**   |
| 3   | **默认 `production`（全本地文件）**：2 个异步页共享 `library.css`（命中 `minChunks: 2`） | ❌ `library → tailwind → theme → app`                                                              | ❌ `library → tailwind → theme → app`                      | ❌ `library → tailwind → theme → app`            | ❌ `library → tailwind → theme → app`                   | **0**   |
| 4   | **自定义 `cacheGroups`**（`theme` priority 30、`library` priority 20）                   | ❌ `theme → library → tailwind → app`                                                              | ❌ `theme → library → tailwind → app`                      | ❌ `theme → library → tailwind → app`            | ❌ `theme → library → tailwind → app`                   | **0**   |
| 5   | **`splitChunks.maxSize: 15000`**（单个大 CSS 链被 `maxSize` 拆分）                       | ❌ 按文件路径字母序（如 `app → library → tailwind → theme` 或 `library → app → tailwind → theme`） | ❌ 同左（按路径字母序，宿主 `app` 甚至早于其 `@import`！） | ❌ 同左                                          | ❌ 同左                                                 | **0**   |

核心结论：

- 即使**完全不自定义 `splitChunks`**（默认 `production` 配置），只要单个 CSS 文件中间的 `@import` 命中了 `defaultVendors` 或 `minChunks: 2`，层叠顺序就会静默反转；
- `cacheGroups` 的 `priority` 会直接改写单个 CSS 文件内 `@import` 的生效顺序；
- `maxSize` 会按模块路径字母序把单个 CSS 文件和它的 `@import` 切散，甚至导致宿主 `app.css` 排在被 `@import` 的样式之前；
- 上述问题在 webpack / Rspack、builtin CSS / `css-loader + extract` 上**完全相同**。

### 1.3 为什么扁平时间戳（Lamport clock）不适用，更接近 CSS `z-index` 模型

试图用单一整数时间戳表示全局 CSS 顺序存在本质缺陷：

```js
// entry.js
import './a.js'; // a -> a1 -> a2 -> a3.css (深度 4)
import './b.js'; // b -> b1.css            (深度 2)
```

- 正确层叠顺序要求 `a` 整棵子树都在 `b` 之前（`a3.css ≺ b1.css`）。
- 若仅沿依赖边计算 Lamport 逻辑时钟 $L(v) = \max_{u \to v} L(u) + 1$，会得到 `L(a3) = 4 > L(b1) = 2`，兄弟子树顺序直接反转。
- 若强行将 `a` 子树的最大深度传播给兄弟节点 `b`，则 `a` 内部每增删一层都会引起后续所有兄弟编号联动，退化为全局全序编号，破坏缓存稳定性。

CSS 的依赖顺序本质上更像 **CSS `z-index` 的层叠上下文（Stacking Context）模型**：

- 每棵子树构成独立的局部顺序空间（层级路径字典序：`[0, 0, 0, 0]` 永远小于 `[1, 0]`）；
- 局部子树内部增删节点不影响兄弟子树的顺序；
- 真正的物理硬限制在于：当 **`splitChunks` 合并**把夹住共享模块的「前置私有样式」与「后置私有样式」压进同一个 `<link>` 文件时，单个 `<link>` 物理上无法被劈成两半去夹住另一个共享 `<link>`（即「三明治问题」）。

---

## 2. 设计目标与严格边界

### 2.1 核心边界：只保证单个 CSS 文件内部的 `@import` 执行顺序可控

本设计刻意将保证边界收缩到**最具工程价值、且可 100% 确定性保证**的范围内：

1. **保证（Guarantees）**：
   - **单个 CSS 文件内部的 `@import` 顺序在任意 `splitChunks` 参数下严格可控**：
     例如 `@import "./tailwind.css"; @import "./library.css"; @import "./theme.css";`，保证在该 CSS 文件被加载时，生效顺序严格为 `tailwind → library → theme → 宿主自身`。
   - **保留前缀共享 `@import` 的跨 chunk 拆包能力**：
     例如多个异步 chunk 都以 `@import "./tokens.css"; @import "./page.css";` 开头时，`tokens.css` 仍可被拆成共享 chunk 复用，同时保证每个依赖它的异步 chunk 内 `tokens.css` 一定在 `page.css` 之前加载。
   - **按真实成本做拆包决策，直接复用现有 `optimization.splitChunks` 参数**：
     不再像已移除的 `CssChunkingPlugin`（`#17857`）那样维护第二套与 `SplitChunksPlugin` 打架的分包器。

2. **明确非目标（Explicit Non-Goals）**：
   - **不处理跨模块（不同 JS 模块 / 不同 CSS 模块 / 不同异步 chunk）之间的隐式加载顺序**：
     跨模块的 CSS 依赖顺序在动态路由、条件加载、多入口场景下本质不可控，强行维护全站跨模块顺序不仅收益极低，还会引入高昂的全局耦合和请求数膨胀，没有处理价值。
   - 仅当两个样式位于**同一个 CSS 文件的 `@import` 链内部**时，才受本模型的严格顺序约束。

---

## 3. 核心设计方案

### 3.1 阶段一：在 `ModuleGraph` 上计算单个 CSS 模块的真实成本

在 `build_module_graph` 完成后，沿已解析的 CSS `@import` 依赖边遍历（无需重扫 AST）：

1. **计算真实依赖闭包成本**：
   对每个 CSS 文件 $m$，其真实体积不再只是 `self_size(m)`，而是包含自身及传递 `@import` 依赖子树的真实打包体积 `closure_size(m)`，避免仅含 `@import` 的壳文件体积失真。
2. **与条件 `@import` 重构的衔接（长期方向）**：
   将带 `@media` / `@supports` / `@layer` 条件的 `@import` 展开下推至 render 阶段（`ModuleGraph` 保持一文件一模块），既天然保证单文件内条件 `@import` 的严格顺序，又从根上消除 `#18278` 的 `ModuleIdentifier` 无限裂变问题。

### 3.2 阶段二：单 CSS 文件内 `@import` 的拆包约束（前缀抽离 vs 三明治成本权衡）

对单个 CSS 文件的 `@import` 链 $[m_1, m_2, \dots, m_k, \text{host}]$，当 `SplitChunksPlugin` 考虑将其中的某个共享 `@import` 模块 $S$ 抽成共享 chunk 时，按 $S$ 在该 CSS 文件顺序中的位置分两类处理：

#### 情况 A：前缀共享 `@import`（零成本安全抽离）

```css
/* entryA.css */
@import './tokens.css'; /* 共享，位于前缀 */
@import './page.css';
```

- $S$ 前面没有任何留在原 chunk 里的私有 CSS：直接拆成共享 chunk `common.css` 插在原 chunk 前面。
- 无论哪个异步 chunk 先加载 `common.css`，后加载的 `entryA` 复用已存在的 `<link common.css>` 并追加 `entryA.css`，在 `entryA` 内部始终满足 `tokens < page`（中间夹着的其他无关异步 chunk 不关心）。
- **代价**：零额外 `<link>` 请求，现有 `appendChild` 运行时即成立。

#### 情况 B：非前缀共享 `@import`（三明治位置：`tailwind → library → theme → app`）

```css
/* app.css */
@import './tailwind.css'; /* 私有 */
@import 'ui-lib/library.css'; /* 共享 / vendor，被夹在中间 */
@import './theme.css'; /* 私有 */
```

此时**绝不允许**像现状一样把 `library.css` 直接抽到 `tailwind.css` 前面，也不允许 `maxSize` 按路径字母序切散。只能在以下两个保序策略中按真实成本二选一：

| 策略                                                   | 产出结构                                                              | 真实成本                                    | 适用场景                                                                               |
| ------------------------------------------------------ | --------------------------------------------------------------------- | ------------------------------------------- | -------------------------------------------------------------------------------------- |
| **策略 1：放弃抽离，随宿主内联保留**                   | `app.css(tailwind → library → theme → app)`                           | 额外重复字节 `(k - 1) × real_size(library)` | 共享文件较小、或受 `maxRequests` / `minRemainingSize` 限制时，零额外请求、无需改运行时 |
| **策略 2：三明治切分 + 运行时局部锚点 `insertBefore`** | `[app-before.css(tailwind), library.css, app-after.css(theme + app)]` | 宿主多出 **1 个 `<link>` 请求**             | 共享文件很大（如大型 UI 库），去重省下的字节显著高于多 1 个请求的成本                  |

#### `maxSize` 切分约束

当单个 CSS 文件的 `@import` 链触发 `splitChunks.maxSize` 时，必须**沿 `@import` 依赖顺序做连续区间切分**（如 `[tailwind] → [library] → [theme, app]`），严禁按模块文件路径字母序重排。

### 3.3 阶段三：运行时局部锚点 `insertBefore`（仅策略 2 需要）

若采用策略 2 将 `app.css` 切为 `[app-before(tailwind), library, app-after(theme + app)]`：

- 当另一异步路由先加载了 `library.css` 后，普通 `appendChild` 会把 `app-before(tailwind)` 追加到 `library.css` 后面，重新破坏 `tailwind → library` 顺序。
- 运行时只需按该异步 chunk 自身的有序 CSS chunk 列表 $[c_0, c_1, \dots, c_{n-1}]$ **从右向左**遍历并维护锚点 `nextLink`：

```js
let nextLink = null;
for (let i = cssChunks.length - 1; i >= 0; i--) {
  const existing = findExistingLink(cssChunks[i]);
  if (existing) {
    nextLink = existing;
    continue;
  }
  const link = createStylesheetLink(cssChunks[i]);
  document.head.insertBefore(link, nextLink);
  nextLink = link;
}
```

- 先加载 `pageB`（DOM：`[library, pageB]`），后加载 `pageA`（`[app-before, library, app-after]`）→ 最终 DOM 为 **`[app-before(tailwind), library, pageB, app-after(theme + app)]`**，单个 CSS 文件内部 `tailwind → library → theme → app` 严格成立，且**不需要全局时间戳**。
- （注：若单个 CSS 文件同时包含两个独立共享三明治块 $S_1 \prec S_2$ 且此前无关路由恰好按反序先加载了 $S_2$ 再加载了 $S_1$，局部锚点无法在不移动已有 `<link>` 的前提下修复，可通过不独立拆出第二个共享块或合并为单段规避。）

### 3.4 与现有 `optimization.splitChunks` 参数的映射

本方案无需新增复杂超参，直接复用用户熟悉的 `optimization.splitChunks` 配置：

| 现有参数                                          | 在本模型中的作用                                                                            |
| ------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| `cacheGroups` / `minChunks` / `test` / `priority` | 决定哪些共享 `@import` 有资格进入拆包候选                                                   |
| `minSize`                                         | 充当请求等价成本阈值：共享 `@import` 真实闭包体积不达标则留在宿主内联，不劈三明治           |
| `maxAsyncRequests` / `maxInitialRequests`         | 前缀抽离请求数 `+1`；三明治切分（劈出 `before` + `after`）请求数 **`+2`**，超限自动退回内联 |
| `minRemainingSize`                                | 防止劈出极碎的 `before` / `after` 残留 chunk                                                |
| `maxSize`                                         | 按 `@import` 有序列表做连续区间切分，不再按文件名排序                                       |

> **默认值注意点**：当前 Rspack 默认 `minSize` 为 `{ javascript: 20000, css: 0, unknown: 20000 }`（`packages/rspack/src/config/defaults.ts`）。开启保序三明治拆分时，`css: 0` 会导致几十字节的小共享 CSS 也把宿主劈成 3 个 chunk，因此三明治切分需要非零的最小体积门槛（例如复用 JS 的 `20000` 或显式配置的 `minSize.css`）。

---

## 4. 业界对照：Rspack 旧 `CssChunkingPlugin` 与 Next.js 最新方案（2026）

### 4.1 演进脉络

1. **Next.js Webpack 侧（`packages/next/src/build/webpack/plugins/css-chunking-plugin.ts`）**：
   - 2024-03 引入（`#63157`），2024-07（`#67373`）补了禁止 Global CSS 跨 chunk 泄露后**基本冻结，无新架构**。
   - Rspack 1.4 引入的 `rspack.experiments.CssChunkingPlugin` 即直接仿照此实现。
2. **Rspack 侧（2026-12，PR `#17857`）**：
   - 已移除实验性的 `CssChunkingPlugin`，因为它在 `optimize_chunks(stage = 5)` 与 `SplitChunksPlugin(stage = 10)` 双轨并行且互相冲突，维护成本过高。
3. **Next.js Turbopack 侧（2026-05 至 2026-12，新方案：`experimental.cssChunking: "graph"`）**：
   - 2026-05（PR `vercel/next.js#93606`）引入并持续演进（`#95088`、`#95579`、`#98860`、`#101782`；相关顺序修复见 `#89615`），位于 `turbopack-core/src/module_graph/style_groups_graph/`。

### 4.2 Next.js Turbopack `cssChunking: "graph"` 算法概要

管线为 5 阶段：

```text
create_graph → make_acyclic → linearize → split_into_chunks → assemble batches
```

1. **`create_graph`**：将每个 ChunkGroup 的后序 CSS 列表转成有向加权图（`later → earlier` 累计共现权重）。
2. **`make_acyclic`**：对多节点 SCC 用加权 Feedback-Arc 启发式 + 局部插入优化去环，保留高频共现强边。
3. **`linearize`**：Kahn 拓扑排序 + 跨 ChunkGroup 共现次数优先，产出全站唯一线性序列 `global_order` 与排序键 `StyleItemInfo::order: Some(u32)`。
4. **`split_into_chunks`**：在 `global_order` 上自底向上贪心合并相邻区间，最小化成本函数：
   $$\text{cost}(\text{chunk}, \text{group}) = \text{group\_total\_size}^{-\text{weight\_distribution}} \times (\text{chunk\_size} + \text{request\_cost})$$
   - 超 `max_chunk_size` 或 `GlobalStyle` 泄露给无关 ChunkGroup 时成本为 $+\infty$。
5. **`style_production.rs`**：各 ChunkGroup 按 `StyleItemInfo::order` 稳定排序发射 `<link>`。

### 4.3 方案对比与借鉴点

| 维度                            | Next.js Turbopack `cssChunking: "graph"`                                        | 本文设计（单 CSS 文件保序 `SplitChunks`）                                  |
| ------------------------------- | ------------------------------------------------------------------------------- | -------------------------------------------------------------------------- |
| **保证范围**                    | 试图全站跨模块全局线性化（面向 App Router SSR 静态路由）                        | **仅保单个 CSS 文件内部 `@import` 顺序**，跨模块不做处理                   |
| **重复策略**                    | 强约束零重复（每模块全站只进 1 个 chunk），允许对 CSS Modules **over-shipping** | **禁止 over-shipping**；小三明治共享样式宁可内联重复也不破坏顺序           |
| **与 `SplitChunksPlugin` 关系** | Turbopack 独立管线，无 webpack `SplitChunks` 历史包袱                           | 原生融入 `SplitChunksPlugin`，复用现有参数体系，无双轨冲突                 |
| **可借鉴点**                    | 用同字节量纲的 `request_cost` 量化「多 1 个请求 vs 字节成本」                   | 直接对应 `minSize` 决策「三明治内联重复字节 vs 切分多 1 个 `<link>` 请求」 |

---

## 5. 实现概要与验证结果（仅 Builtin CSS）

### 5.1 改动清单

仅处理 Rspack 原生 Builtin CSS（`type: "css*"` / `DependencyType::CssImport`），不修改 `CssExtractRspackPlugin`：

1. **单 CSS 文件 `@import` 链提取与保序拆包（`crates/rspack_plugin_split_chunks/`）**：
   - `src/plugin/css_import_order.rs`：
     - `CssImportOrderContext::collect`：在 `SplitChunksPlugin` 入口收集所有原生 CSS 单文件 `@import` 链（`DependencyType::CssImport` DFS 后序）；无 `@import` 链时走零开销快路径。
     - `filter_sandwiched_css_chunks`（策略 1 vs 策略 2 门控）：在提交拆包前识别三明治抽离；非 `enforce` / 未超 `enforceSizeThreshold` 时，同时校验额外 `pre_chunk` 的请求预算（`actual_requests + 1 < allowed_max_request`）及三明治有效体积阈值（优先取显式 `minSize[css_ty]`，若为 `0` 或缺省则回退到 `minSize[javascript]`）；不达标时仅拒绝该三明治 CSS 从宿主抽离（保留宿主内联、不阻塞同组 JS 拆包）。
     - `normalize_css_import_chunks`（后处理）：
       1. 不动点二分切分（`bisect_sandwiched_chunks`）：对被其他 chunk 割断的非连续 `@import` 链段，将前置段拆入纯 CSS `pre_chunk`（附带 `Mutation::ChunkAdd` / `Mutation::ChunkSplit`），末段与 JS 留在原 chunk；
       2. 稳定 Kahn 拓扑重排（`reorder_chunk_groups_and_mark_async`）：按原顺序索引小根堆对含跨 chunk `@import` 约束的 `ChunkGroup.chunks` 做局部拓扑排序；
       3. 对跨多个 CSS chunk 的异步 `ChunkGroup` 标记 `ChunkGroup::has_ordered_css_chunks = true`（并在 `ChunkGroup::assign_hmr_loading_chunks` 中保留显式有序加载列表）。
   - `src/plugin/max_size.rs`：当 chunk 包含 `@import` 链模块时，将其与非链模块分离，沿 `@import` 拓扑序按 `allow_max_size` / `min_size` 做连续区间切分（`contiguous_split_indices`），不再按文件路径字母序重排。
2. **运行时从右向左局部锚点 `insertBefore`（`rspack_core` / `rspack_plugin_runtime` / `rspack_plugin_css` / `rspack_plugin_esm_library`）**：
   - 新增内部标志 `RuntimeGlobals::HAS_CSS_ANCHOR`（仅在异步 `ChunkGroup` 实际存在多 chunk Builtin CSS `@import` 约束时注入，对普通构建零运行时字节开销、零快照差异）。
   - `RuntimeTemplate::block_promise`：对标记了 `has_ordered_css_chunks` 的异步加载点，从右向左发出 `Promise.all([__webpack_require__.e(last), __webpack_require__.e(mid, ..., last), __webpack_require__.e(pre, ..., mid)])`，并跳过纯 JS chunk 作为锚点。
   - `ensure_chunk.ejs` 与 `rspack_plugin_css/src/runtime/css_loading*.ejs`：同步透传 `beforeChunkId` 并查找对应 `<link>` 锚点执行 `anchor.parentNode.insertBefore(link, anchor)`（找不到锚点时回退 `appendChild`），兼容先加载 `PageB` 后加载 `PageA`、SSR 已有 `<link>` 以及并发加载。

### 5.2 验证结果

- `tests/rspack-test/configCases/split-chunks/css-at-import-order/` 覆盖 Builtin CSS **9 组场景**：
  - 原有 6 场景（`no-split-chunks`、`default-async-vendor`、`chunks-all-initial`、`default-async-shared-local`、`custom-cache-groups-priority`、`max-size`）：全部由乱序修复为严格的 `tailwind → library → theme → app` 且 `0 warning`；
  - `async-small-sandwich-inline`：小于默认 20KB 门槛的三明治共享 CSS 走策略 1 退回宿主内联（`cssAssets = 1`，0 额外请求）；
  - `async-prefix-shared-small`：位于前缀的小共享 CSS 仍正常拆成共享 chunk（`cssAssets = 2`，0 二分请求）；
  - `async-reverse-order-dom`：在 JSDOM 中先 `await import(pageB)` 加载共享 `library.css`，再 `await import(pageA)` 加载三明治路由，验证 `<link>` DOM 顺序与真实 `window.getComputedStyle` 层叠结果均为 `tailwind → library → theme → app`。
- 全量回归测试（`Config` + `RuntimeModeConfig` 下的 `split-chunks`、`css`、`css-extract`，以及 `HotWeb`、`HotSnapshot`、`Incremental-web`、`Cache`、`StatsOutput`、`Normal`、`Normal-prod` CSS 套件）全部通过，零回归。
