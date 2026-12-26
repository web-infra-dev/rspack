import { useLang } from '@rspress/core/runtime';
import type { Chapter } from './timeline';
import styles from './style.module.scss';

const copy: Record<Chapter, [string, string, string]> = {
  tree: [
    'ESM Tree Shaking',
    'Rspack 2.4 follows the constant `key` to see that `Icons[key]` only reads `Bolt`. It can remove the other unused exports.',
    'Rspack 2.4 能追踪常量 `key` 的值，识别出 `Icons[key]` 只用到了 `Bolt`，从而移除其他未使用的导出。',
  ],
  barrel: [
    'Lazy Barrel',
    'When barrels have no side effects, Rspack follows `export *` to find `Bolt` and skips parsing and building the other icons.',
    '对于没有副作用的 barrel，Rspack 2.4 会沿着 `export *` 逐层查找 `Bolt`，跳过其他图标模块的解析和构建。',
  ],
  ids: [
    'Compact IDs',
    'Rspack 2.4.0 switches the default ID strategy for production builds from `deterministic` to `compact-hashed`. Shorter module and chunk IDs make bundles smaller.',
    'Rspack 2.4.0 将生产构建的默认 ID 策略从 `deterministic` 改为 `compact-hashed`。模块和 Chunk 的 ID 更短，产物也更小。',
  ],
  calls: [
    'Smaller Function Calls',
    'When an imported function does not use `this`, Rspack 2.4 can drop the `(0, …)` wrapper and emit `react.useState(0)` directly.',
    '如果导入的函数不依赖 `this`，Rspack 2.4 就能去掉 `(0, …)` 这层包裹，直接生成 `react.useState(0)`。',
  ],
  disk: [
    'Native Disk Output',
    'On native platforms, Rspack 2.4 writes to disk directly from Rust by default. One compiler can write `main.js` while another runs a synchronous loader on the Node.js main thread.',
    '在原生平台上，Rspack 2.4 默认由 Rust 直接写盘。即使一个编译器的同步 loader 占用了 Node.js 主线程，另一个编译器也能同时写入 `main.js`。',
  ],
  cache: [
    'New Cache Backend',
    'Memory and persistent caches now use the new backend by default. Remove `experiments.newCache` and set `cache` directly to enable persistent caching.',
    '内存缓存和持久化缓存默认使用新版后端。可以移除 `experiments.newCache`，直接配置 `cache` 启用持久化缓存。',
  ],
  loader: [
    'Loader Cache',
    'Rspack 2.4 improves the loader cache hit rate, so loaders run less often.',
    'Rspack 2.4 让 Loader 缓存更容易命中，减少重复编译。',
  ],
  parallel: [
    'Parallel Loaders v2',
    '`parallel-v2` dispatches loader tasks directly from Rust to worker threads, bypassing the Node.js main thread. This avoids main-thread relay overhead and keeps workers running even when the main thread is busy.',
    '`parallel-v2` 由 Rust 直接向 Worker 线程派发任务，完全绕过 Node.js 主线程，避免中转开销，即使主线程繁忙也能保持 Worker 持续执行。',
  ],
  as: [
    'module.rules[].as',
    'Add a virtual extension with `as`. Later and nested rules match `bolt.svg.txt`, while Rspack and loaders still read the original `bolt.svg`.',
    '用 `as` 添加虚拟后缀，后续规则和嵌套规则会按 `bolt.svg.txt` 匹配。Rspack 和 loader 仍然读取原文件 `bolt.svg`。',
  ],
  hmr: [
    'More Reliable HMR',
    'Hot updates in Rspack 2.4 are less likely to fall back to a full page reload.',
    'Rspack 2.4 提升了热更新的可靠性，减少了回退到整页刷新（full reload）的情况。',
  ],
};

function HotUpdate({ zh }: { zh: boolean }) {
  const steps = [
    {
      icon: 'M2 7l10-5 10 5-10 5z M2 12l10 5 10-5 M2 17l10 5 10-5',
      title: zh ? '缩小热更新范围' : 'Keep updates local',
      detail: zh
        ? '当最后一个可加载的 chunk 能唯一确定整组依赖时，require.e 只传它的 ID。拆出新依赖时，更新映射即可，无需改写调用方。'
        : 'When the last chunk ID identifies the group, require.e uses it alone. The importer can stay unchanged when dependencies move.',
      example: (
        <span>
          require.e(<b>'icons'</b>)
        </span>
      ),
    },
    {
      icon: 'M12 2v13m-6-6 6 6 6-6 M3 15v4a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-4',
      title: zh ? '拉取新增依赖 chunk' : 'Fetch new dependency chunks',
      detail: zh
        ? '如果已加载的 icons 新增了对 theme.js 的依赖，HMR 会在执行 accept 回调前加载它，避免找不到模块。'
        : 'If the loaded icons group now needs theme.js, HMR loads it before the accept callback runs.',
      example: (
        <span>
          <b>+ theme.js</b> → accept()
        </span>
      ),
    },
    {
      icon: 'M12 2 3 6v6c0 5 6 9 9 10 3-1 9-5 9-10V6z M8 12l3 3 5-6',
      title: zh ? '避免混用新旧代码' : 'Reject mismatched chunks',
      detail: zh
        ? '运行时会在安装前校验内容哈希。如果 import() 拿到旧版 icons.js，运行时会尝试自主更新到最新版本。'
        : 'The runtime checks the content hash before installation. If import() gets an old icons.js, it tries to load the latest version automatically.',
      example: (
        <span>
          icons.js <s>v1</s> → <em>v2 ✓</em>
        </span>
      ),
    },
  ];
  return (
    <ol className={styles.hmr}>
      {steps.map(({ icon, title, detail, example }) => (
        <li key={title}>
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d={icon} />
          </svg>
          <div>
            <strong>{title}</strong>
            {detail}
          </div>
          <code>{example}</code>
        </li>
      ))}
    </ol>
  );
}

// Text counterparts to the canvas demos for the static edition.
const examples = {
  tree: "import * as Icons from './icons'\nconst key = 'Bolt'\nrender(Icons[key])\n\n// → render(Icons.Bolt)",
  barrel:
    "// icons.ts\nexport * from './paths'\n\n// paths.ts\nexport { Bolt } from './bolt'",
  ids: "moduleIds: 'compact-hashed'\nchunkIds:  'compact-hashed'\n\n// 342.js → v.js\n// 353() {} → i() {}",
  calls: '(0, react.useState)(0)\n  ↓\nreact.useState(0)',
  disk: '2.3   Rust → Node.js → main.js\n2.4   Rust → main.js',
  loader:
    'theme.less → less-loader → CSS\n             ↓\ntheme.less → cache hit   → CSS',
  parallel: 'v1  Rust → Node.js → Worker → Node.js → Rust\nv2  Rust ⇄ Worker',
};

function Example({ id }: { id: Chapter }) {
  if (id === 'cache') {
    return (
      <code className={styles.example}>
        <b>export default</b>
        {' {\n  cache: { type: '}
        <i>'persistent'</i>
        {' },\n}'}
      </code>
    );
  }
  if (id === 'as') {
    return (
      <code className={styles.example}>
        {'{\n  test: '}
        <i>{'/\\.svg$/'}</i>
        {',\n  '}
        <b>as</b>
        {': '}
        <i>'[resource-path].txt'</i>
        {',\n}'}
      </code>
    );
  }
  if (id === 'hmr') return null;
  return (
    <code className={styles.example} data-static-only>
      {examples[id]}
    </code>
  );
}

export function Caption({ id }: { id: Chapter }) {
  const zh = useLang() === 'zh';
  const [title, enText, zhText] = copy[id];
  return (
    <section className={styles.caption} data-caption={id}>
      <div>
        <h2 lang="en">{title}</h2>
        <p>
          {(zh ? zhText : enText)
            .split('`')
            .map((text, i) => (i % 2 ? <code key={text}>{text}</code> : text))}
        </p>
      </div>
      {id === 'hmr' ? <HotUpdate zh={zh} /> : <Example id={id} />}
    </section>
  );
}
