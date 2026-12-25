# Order-Preserving CSS SplitChunks design

> Related context:
>
> - Discussion [#18278](https://github.com/web-infra-dev/rspack/discussions/18278) (Native CSS conditional `@import` explosion and CSS `splitChunks` limitations)
> - PR [#17857](https://github.com/web-infra-dev/rspack/pull/17857) (Removal of experimental `CssChunkingPlugin`)

---

## 1. 背景与问题分析

### 1.1 JS 与 CSS 在 `splitChunks` 上的根本模型差异

现有的 `SplitChunksPlugin` 是围绕 **JS / ESM 模型**设计的：

| 维度                 | JS / ESM                                                  | CSS (`exportType: "link"`)                                                                   |
| -------------------- | --------------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| **Chunk 角色**       | 传输容器（只注册 `__webpack_modules__`，加载 ≠ 执行）     | **加载即生效**，DOM 中 `<link>` 的先后顺序直接决定层叠优先级                                 |
| **拆包对顺序的影响** | 无影响（执行顺序完全由 `__webpack_require__` 调用栈控制） | **直接破坏顺序**（把中间模块抽到共享 chunk 并 `insert_chunk` 到原 chunk 前面会反转层叠顺序） |
| **模块体积统计**     | 每个 JS 模块独立计算 `size()`                             | CSS 模块的 `size()` 仅计算单文件自身源码长度，不包含其 `@import` 依赖子树的真实体积          |

因此，把现有 `SplitChunksPlugin` 直接套用在 CSS（无论是 webpack 内置 CSS、Rspack builtin CSS，还是 `MiniCssExtractPlugin` / `CssExtractRspackPlugin`）上存在以下结构性问题：

1. **跨 chunk 顺序无保障**：单 chunk 内部有基于 `ChunkGroup::module_post_order_index` 的拓扑归并排序与 `Conflicting order` 警告；但跨 chunk 时，`SplitChunksPlugin` 统一将共享 chunk 插在原 chunk 前面，运行时加载器（`css_loading.ejs`）一律直接 `document.head.appendChild(link)`，无法保证符合 `import` / `@import` 顺序。
2. **三明治抽离静默破坏顺序**：在 `a.css` / `a.js` 中先引入私有样式 `x.css`、再引入共享样式 `shared.css`、再引入私有样式 `y.css` 时，抽走 `shared.css` 插到最前面会使实际顺序变为 `shared.css → x.css → y.css`，且跨 chunk 乱序不会触发任何告警。
3. **壳文件体积失真**：仅含 `@import` 语句的 CSS 入口文件自身只有几十字节，但真实打包成本包含其 `@import` 依赖子树；按单文件 `size()` 做 `minSize` / `maxSize` 决策会导致误判。
4. **条件 `@import` 进 `ModuleIdentifier` 带来的连带复杂度**：为了把带条件的 `@import` 拆成独立模块喂给 `SplitChunksPlugin`，必须将 `@media` / `@supports` / `@layer` 编码进 `ModuleIdentifier`，引发条件循环爆炸与无环翻倍问题（见 `#18278`），而拆出去之后连 `@import` 顺序本身都保不住。

### 1.2 为什么扁平时间戳（Lamport clock）不适用，更接近 CSS `z-index` 模型

试图用单一整数时间戳表示全局 CSS 顺序存在本质缺陷：

```js
// entry.js
import './a.js'; // a -> a1 -> a2 -> a3.css (深度 4)
import './b.js'; // b -> b1.css            (深度 2)
```

- 正确层叠顺序要求 `a` 整棵子树都在 `b` 之前（`a3.css ≺ b1.css`）。
- 若仅沿依赖边计算 Lamport 逻辑时钟 $L(v) = \max_{u \to v} L(u) + 1$，会得到 `L(a3) = 4 > L(b1) = 2`，兄弟子树顺序直接反转。
- 若强行将 `a` 子树的最大深度传播给兄弟节点 `b`，则 `a` 内部每增删一层都会引起后续所有兄弟编号联动，退化为全局全序编号，破坏缓存稳定性。

CSS 的 `import` 顺序本质上更像 **CSS `z-index` 的层叠上下文（Stacking Context）模型**：

- 每棵子树构成独立的局部顺序空间（层级路径字典序：`[0, 0, 0, 0]` 永远小于 `[1, 0]`）；
- 局部子树内部增删节点不影响兄弟子树的顺序；
- 真正的难点在于：当 **DAG 共享模块** 与 **`splitChunks` 合并**把分属不连续区间的模块压进同一个 `<link>` 文件时，单个 `<link>` 物理上无法被劈成两半去夹住另一个共享 `<link>`（即「三明治问题」）。

---

## 2. 设计目标与边界

### 2.1 目标（Guarantees）

1. **单模块 / 单异步 chunk 内部严格保序**：
   对于任意单个 CSS 模块（及其 `@import` 树）或单个异步 chunk 内的依赖链，保证样式加载顺序严格符合源码中的 `import` / `@import` 顺序。例如：
   ```css
   @import './tokens.css';
   @import './page.css';
   ```
   保证在该异步 chunk 加载时，`tokens.css` 一定在 `page.css` 之前生效。
2. **保留跨异步 chunk 的共享拆包能力**：
   上例中的 `tokens.css` 仍可被拆成独立共享 chunk（如 `common.css`）被多个异步 chunk 复用，不因保序而退化成全部内联重复。
3. **基于真实成本做拆包决策**：
   在 `ModuleGraph` 上计算每个 CSS 模块包含自身及依赖闭包的真实体积，同时把「保序所需的额外 `<link>` 请求或内联重复字节」纳入成本权衡。
4. **与现有 `SplitChunksPlugin` 原生融合**：
   不再像已移除的 `CssChunkingPlugin`（`#17857`）那样作为独立于 `SplitChunksPlugin` 的第二套分包阶段并存运行，避免两套算法互相拆台。

### 2.2 非目标（Explicit Non-Goals）

1. **不处理无共享依赖关系的不同异步 chunk 之间的相对顺序**：
   不同路由或按交互动态触发的异步 `import()` 之间，加载时机由用户行为决定，本身不可控；只要各异步 chunk 内部满足自身依赖顺序即可，互不依赖的异步 chunk 谁先谁后不做强保证。
2. **不强行消解跨入口固有冲突**：
   若入口 1 写 `A → B`、入口 2 写 `B → A`，在全局单份 CSS 语义下不存在同时满足两者的线性顺序，继续沿用冲突告警机制。

---

## 3. 核心设计方案

### 3.1 阶段一：在 `ModuleGraph` 上计算 CSS 真实成本

在 `build_module_graph` 完成后，沿已解析的 CSS 依赖边遍历（无需重扫 AST）：

1. **计算模块依赖闭包体积**：
   对每个 CSS 模块 $m$，区分：
   - **自身体积** `self_size(m)`；
   - **依赖闭包真实体积** `closure_size(m)`：自身与所有传递 `@import` 依赖的去重总字节数；
   - **独占依赖体积** `exclusive_size(m)`：仅被 $m$（或其所在宿主）引用的 `@import` 子树字节数。
2. **原子单元与条件 `@import` 简化（长期方向）**：
   - 将不可安全拆出的 `@import`（尤其是带 `@media` / `@supports` / `@layer` 条件的 `@import`）下推至 render 阶段按依赖树展开，`ModuleGraph` 保持一文件一模块，以 `closure_size(m)` 作为其拆包体积依据，可同时根治 `#18278` 的条件 `@import` 爆炸问题。

### 3.2 阶段二：带顺序约束的 CSS 拆包（前缀抽离 vs 三明治成本权衡）

对每个同步依赖组 / chunk，先确定其合法的 CSS 依赖顺序序列 $[m_1, m_2, \dots, m_k]$。当 `SplitChunksPlugin` 考虑将共享 CSS 模块集合 $S$ 抽成共享 chunk 时，按 $S$ 在各个引用 chunk 中的相对位置分两类处理：

#### 情况 A：前缀共享 CSS（零成本安全抽离）

当 $S$ 在所有引用它的 chunk 中都位于**前缀位置**（即没有任何留在原 chunk 里的私有 CSS 排在 $S$ 之前）时，例如：

```css
/* entryA.css */
@import './tokens.css';
@import './page.css';

/* entryB.css */
@import './tokens.css';
@import './other.css';
```

- 直接将 `tokens.css` 拆入共享 chunk `common.css` 并置于 `entryA.css`、`entryB.css` 之前。
- **异步加载顺序验证**：
  - `entryA` 先加载：DOM 为 `[common(tokens), entryA(page)]` → `tokens < page` 成立；
  - `entryB` 先加载、`entryA` 后加载：`common(tokens)` 已在 DOM 中，追加 `entryA(page)` 后 DOM 为 `[common(tokens), entryB(other), entryA(page)]` → **在 `entryA` 内部依然严格满足 `tokens < page`**，中间无关的 `entryB` 不影响保证。
- **代价**：零额外 `<link>` 请求，**连现有 `appendChild` 运行时都无需修改**。

#### 情况 B：非前缀共享 CSS（三明治位置：`reset.css → tokens.css → page.css`）

```css
/* entryA.css */
@import './reset.css'; /* 仅 entryA 使用 */
@import './tokens.css'; /* entryA、entryB 共用 */
@import './page.css'; /* 仅 entryA 使用 */
```

此时**绝对禁止**直接把 `tokens.css` 抽到 `entryA` 前面（会破坏 `reset → tokens`）。必须在以下两个保序选项之间按**真实成本**二选一：

| 策略                                             | 产出结构                                                       | 真实成本                                              | 适用场景                                                            |
| ------------------------------------------------ | -------------------------------------------------------------- | ----------------------------------------------------- | ------------------------------------------------------------------- |
| **策略 1：放弃抽离，内联保留**                   | `entryA.css(reset, tokens, page)`、`entryB.css(tokens, other)` | 额外重复下载字节：`(k - 1) × real_size(tokens)`       | `tokens.css` 体积较小（小于请求开销阈值），零额外请求，无需改运行时 |
| **策略 2：切分宿主 + 运行时锚点 `insertBefore`** | `[entryA-pre(reset), common(tokens), entryA(page)]`            | 宿主多出 **1 个 `<link>` HTTP 请求** + 少量压缩率损失 | `tokens.css` 体积很大，去重收益显著高于多 1 个请求的成本            |

决策准则：

```text
if dedup_saved_bytes(S) > extra_split_requests(S) * request_cost_bytes:
    split S and bisect affected sandwich chunks (requires anchor insertBefore)
else:
    keep S inlined in the sandwich chunk(s) to preserve order without extra requests
```

### 3.3 阶段三：运行时局部锚点 `insertBefore`（仅策略 2 需要）

#### 为什么三明治切分后不能继续用 `appendChild`

假设采用策略 2 将 `entryA` 切为 `[entryA-pre(reset), common(tokens), entryA(page)]`：

- 若用户先触发 `entryB`，DOM 中已经存在 `[common(tokens), entryB(other)]`；
- 随后用户触发 `entryA` 时，若运行时仅执行 `appendChild`，已存在的 `common(tokens)` 不会移动，而新创建的 `entryA-pre(reset)` 会被追加到 `<head>` 末尾，DOM 变为 `[common(tokens), entryB, entryA-pre(reset), entryA(page)]`，`reset → tokens` 顺序依然被破坏。

#### 局部从右向左锚点插入（无需全局时间戳）

加载单个异步 chunk 对应的有序 CSS chunk 列表 $[c_0, c_1, \dots, c_{n-1}]$ 时，**从右向左**遍历并维护锚点 `nextLink`（初始为 `null`）：

```js
let nextLink = null;
for (let i = cssChunks.length - 1; i >= 0; i--) {
  const existing = findExistingLink(cssChunks[i]);
  if (existing) {
    // 复用已存在的共享 chunk，将其作为左侧新 chunk 的插入锚点
    nextLink = existing;
    continue;
  }
  const link = createStylesheetLink(cssChunks[i]);
  document.head.insertBefore(link, nextLink); // nextLink 为 null 时等价于 appendChild
  nextLink = link;
}
```

回放上述场景（DOM 原为 `[common(tokens), entryB]`，加载 `entryA = [entryA-pre(reset), common(tokens), entryA(page)]`）：

1. `i = 2` (`entryA(page)`)：未存在 → `insertBefore(page, null)`（追加末尾），`nextLink = page`；
2. `i = 1` (`common(tokens)`)：已存在 → 不移动，`nextLink = common`；
3. `i = 0` (`entryA-pre(reset)`)：未存在 → `insertBefore(reset, common)`；
4. 最终 DOM：**`[entryA-pre(reset), common(tokens), entryB, entryA(page)]`**。
   - `entryA` 内部满足 `reset < tokens < page`；
   - `entryB` 内部满足 `tokens < entryB`；
   - 无需任何全局序号或时间戳，无缓存 hash 级联抖动。

> **已知残留边界**：若同一个异步 chunk 同时依赖两个独立的共享 CSS chunk $S_1 \prec S_2$，且此前另外两个互不相干的路由恰好先加载了 $S_2$、后加载了 $S_1$（导致 DOM 中已定型为 $S_2$ 在 $S_1$ 之前），局部锚点无法在不移动已有 `<link>` 的前提下修复。对于这种跨多共享 chunk 的场景，可在构建期避免将存在跨路由偏序依赖的 $S_1, S_2$ 拆成可独立反序加载的共享块，或将其归入已知非目标。

### 3.4 原生 CSS Modules 双 `SourceType` 的协同问题

如 `#18278` 所述，原生 `type: "css/module"` 目前是同时携带 `[SourceType::Css, SourceType::JavaScript]` 的单个 `NormalModule`，会导致：

1. 默认 `minSize: { javascript: 20000, css: 0 }` 下，100KB 的 `.module.css` 会被自身 42B JS `SourceType` 连坐踢出共享 chunk；
2. 强行按 `type: /^css/` 抽包时会连带产出多余的 `.js` chunk，并破坏 `ModuleConcatenationPlugin` 对 className 导出的内联。

若后续推进 CSS-aware `SplitChunks`，建议同时考虑将 CSS Modules 的样式体与 JS `locals` 导出在拆包粒度上解耦（类似 `css-extract` 的拆分效果，但无需子编译）。

---

## 4. 业界对照：Rspack 旧 `CssChunkingPlugin` 与 Next.js 最新方案（2026）

### 4.1 演进脉络

1. **Next.js Webpack 侧（`packages/next/src/build/webpack/plugins/css-chunking-plugin.ts`）**：
   - 引入于 2024-03（`#63157`），2024-07（`#67373`）补了禁止 Global CSS 跨 chunk 泄露的保护后**基本冻结，无重大架构更新**。
   - Rspack 1.4 引入的 `rspack.experiments.CssChunkingPlugin` 即直接参考此实现（`strict` / `loose` 贪心合包器）。
2. **Rspack 侧（2026-12，PR `#17857`）**：
   - 已移除实验性的 `CssChunkingPlugin`。直接原因是它运行在 `optimize_chunks(stage = 5)`，与 `SplitChunksPlugin(stage = 10)` 双轨并行且互相打架，被迫在 JS 侧对 `defaultSizeTypes` 和 `defaultVendors` 打补丁，维护成本过高。
3. **Next.js Turbopack 侧（2026-05 至 2026-12，新方案：`experimental.cssChunking: "graph"`）**：
   - Next.js 在 Turbopack 中保留了旧的 `loose` 模式作为默认（并移除了 webpack 专属的 `strict` / `false`），同时在 2026-05（PR `vercel/next.js#93606`）引入并持续演进了全新的 **基于加权图与成本模型的 CSS 分包器**（`turbopack-core/src/module_graph/style_groups_graph/`，后续演进见 `#95088`、`#95579`、`#98860`、`#101782`；相关顺序修复见 `#89615`）。

### 4.2 Next.js Turbopack `cssChunking: "graph"` 算法剖析

管线分为 5 个阶段：

```text
create_graph → make_acyclic → linearize → split_into_chunks → assemble batches
```

1. **`create_graph`**：遍历每个 ChunkGroup 的后序 CSS 列表 $[m_0, m_1, \dots, m_k]$，对每一对 `later > earlier` 添加有向加权边 `later → earlier`（跨越多组重复出现时累加边权重），并建立模块到有序 ChunkGroup 列表的倒排索引 `ModuleChunkGroups`。
2. **`make_acyclic`**：多路由共现几乎必然产生环。对每个多节点强连通分量（SCC），用加权 Feedback-Arc 启发式 + 有界插入局部优化确定顺序，一次性删掉反向边（优先保留高频共现的强边）。
3. **`linearize`**：Kahn 拓扑排序，当多个后继同时入度归零时，优先选择与前驱**跨 ChunkGroup 共现次数最多**的模块，让高频共现模块在全局序列 `global_order` 中紧邻，并为每个模块（包括单模块 chunk）分配全局排序键 `StyleItemInfo::order: Some(u32)`。
4. **`split_into_chunks`**：在 `global_order` 一维序列上**自底向上贪心合并相邻区间**。每次挑选 `cost(merged) - cost(left) - cost(right)` 最负的相邻切点合并，直至无负收益合并为止：
   $$\text{cost}(\text{chunk}, \text{group}) = \text{group\_total\_size}^{-\text{weight\_distribution}} \times (\text{chunk\_size} + \text{request\_cost})$$
   - `request_cost`（单位与字节相同）：为每个 HTTP `<link>` 请求计费，越大越倾向合并为更少、更大的 chunk；
   - `weight_distribution`：调节小页面权重，越大越惩罚向小页面塞入无关 CSS（减少 over-shipping）；
   - **硬约束**：合并后超 `max_chunk_size` 记为 $+\infty$；Global CSS（`StyleType::GlobalStyle`）若会泄露到原本不含该模块的 ChunkGroup 记为 $+\infty$。
5. **发射阶段（`style_production.rs`）**：每个 ChunkGroup 内按 `StyleItemInfo::order` 稳定排序发射 chunk，避免了旧 `loose` 模式“在首个/末个成员处发射共享 batch”的顺序错乱问题（见 `vercel/next.js#89615`）。

### 4.3 方案对比与借鉴点

| 维度                              | Next.js Turbopack `cssChunking: "graph"`                                                           | 本文设计（顺序感知 CSS `SplitChunks`）                                                                      |
| --------------------------------- | -------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| **核心前提**                      | App Router SSR 已知全站所有路由与静态 `<link>` 列表；强约束「零重复（每模块全站只进 1 个 chunk）」 | 通用 bundler（含 SPA 动态异步加载）；允许小三明治共享样式按成本适度内联重复                                 |
| **排序模型**                      | 全局加权去环 + 线性化生成全站全序 `order: u32`                                                     | 仅保单 chunk / 单模块内部顺序；前缀天然保序，三明治按需切分 + 运行时局部 `insertBefore`                     |
| **Over-shipping（加载无关 CSS）** | **允许**（对 CSS Modules 放宽，用 `weight_distribution` 控度）                                     | **禁止**（共享 chunk 仅由共同引用它的 chunk 加载，绝不塞入无关样式）                                        |
| **与 `SplitChunksPlugin` 关系**   | Turbopack 独立管线（无 webpack `SplitChunksPlugin` 历史包袱）                                      | 直接融入 Rspack `SplitChunksPlugin`，避免双轨冲突                                                           |
| **成本量化**                      | 显式 `request_cost`（字节等价）+ `weight_distribution` 权重                                        | **可直接借鉴 `request_cost` 模型**：用于量化「内联重复字节」vs「切分三明治多 1 个 `<link>` 请求」的决策边界 |
| **Global CSS 保护**               | 显式禁止 Global CSS 泄露到无关 ChunkGroup                                                          | 若未来支持小 chunk 合并优化，同样必须把 Global CSS 零泄露作为硬约束                                         |

### 4.4 对 Rspack 的启发总结

Next.js 的最新演进印证了两个关键结论：

1. **旧的启发式双轨 `CssChunkingPlugin` 已被两家同时淘汰**（Rspack 在 `#17857` 移除；Next.js Webpack 侧冻结、Turbopack 转向图成本模型）。
2. **用统一字节单位的 `request_cost` 把「请求数」和「字节数」放进同一个成本函数**，是平衡 CSS 拆包粒度与顺序约束最清晰的方法——把它引入本文的「真实 `@import` 闭包体积 + 前缀/三明治保序约束」框架中，既不需要全站线性化与 over-shipping，也能在通用 bundler 场景下优雅解决单模块 / 单异步 chunk 的 CSS 顺序保证问题。
