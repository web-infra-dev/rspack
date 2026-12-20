import { useLang } from '@rspress/core/runtime';
import { chapters, type Chapter } from './timeline';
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
    'With the same options and a shared cache, client and SSR builds can reuse the result for `theme.less` even if their rule order differs. Changing `cache.version` on `less-loader` makes it run again.',
    '客户端和 SSR 共用缓存、编译选项相同时，即使规则顺序不同，也能复用 `theme.less` 的编译结果。修改 `less-loader` 的 `cache.version` 会让它重新执行。',
  ],
  as: [
    'module.rules[].as',
    'Add a virtual extension with `as`. Later and nested rules match `bolt.svg.txt`, while Rspack and loaders still read the original `bolt.svg`.',
    '用 `as` 添加虚拟后缀，后续规则和嵌套规则会按 `bolt.svg.txt` 匹配。Rspack 和 loader 仍然读取原文件 `bolt.svg`。',
  ],
  hmr: [
    'More Reliable HMR',
    'When you switch from `import` to `require`, hot updates refresh only current bindings. Stale references no longer force a full reload in this case.',
    '从 `import` 切换到 `require` 时，热更新只刷新当前有效的绑定，避免因访问旧绑定而触发整页刷新。',
  ],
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
  return null;
}

export function Captions() {
  const zh = useLang() === 'zh';
  return chapters.map((id) => {
    const [title, enText, zhText] = copy[id];
    return (
      <section className={styles.caption} data-caption={id} key={id}>
        <h2 lang="en">{title}</h2>
        <p>
          {(zh ? zhText : enText)
            .split('`')
            .map((text, i) => (i % 2 ? <code key={text}>{text}</code> : text))}
        </p>
        <Example id={id} />
      </section>
    );
  });
}
