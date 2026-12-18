// Order matches the scroll positions in the scene.
export function chapters(zh: boolean) {
  return [
    {
      title: zh ? '深入编译器' : 'Inside the compiler',
      text: '',
    },
    {
      title: zh ? '命名空间 Tree Shaking' : 'Namespace tree shaking',
      text: zh
        ? '通过局部字符串常量 key，Rspack 能识别 Icons[key] 访问的是 Bolt，移除其余未使用的导出。'
        : 'The local constant key tells Rspack that Icons[key] reads only Bolt. Unused exports can drop away.',
      pr: 17027,
    },
    {
      title: zh ? '穿过多层 Barrel' : 'Lazy barrels',
      text: zh
        ? 'Bolt 从图形库导入 BoltPath。对于无副作用的 Barrel，Lazy Barrel 能沿 export * 传递请求的名称，跳过无关模块的解析和分析。'
        : 'Bolt imports BoltPath. Lazy barrels now forward that name through export * in side-effect-free barrels, skipping analysis of unrelated modules.',
      pr: 17069,
    },
    {
      title: zh ? '更短的哈希 ID' : 'Compact hashed IDs',
      text: zh
        ? '生产构建默认用稳定哈希的最短可用前缀标识模块和 Chunk，缩短产物中的 ID，同时保持确定性。'
        : 'Production builds now give modules and chunks the shortest available prefix of a stable hash. IDs stay deterministic and take up less space.',
      pr: 17194,
    },
    {
      title: zh ? '更精简的函数调用' : 'Leaner calls',
      text: zh
        ? '当 Rspack 确认导入的函数不依赖 this，就能省掉调用时的 (0, …) 包裹。ESM 和 CommonJS 都支持这项优化。'
        : 'Rspack can remove the (0, …) wrapper when an imported function never reads “this”. The optimization works for both ESM and CommonJS.',
      pr: 17245,
    },
    {
      title: zh ? '按资源配置 Source Map' : 'Source maps by asset',
      text: zh
        ? '用 devtool 数组分别配置 JavaScript 和内置 CSS 的映射精度。例如，为脚本保留列信息，为样式只记录行号。'
        : 'A devtool array lets you choose a different mapping for each asset type. Keep column detail for JavaScript and map CSS by line.',
      pr: 17090,
    },
    {
      title: zh ? '原生写盘' : 'Native disk output',
      text: zh
        ? '在原生平台上，默认磁盘输出可由 Rust 直接写入。即使同步 Loader 占用 Node.js 主线程，写盘也能继续。'
        : 'On native targets, Rust can write assets directly to the default disk filesystem while a synchronous loader keeps the Node.js thread busy.',
      pr: 17278,
    },
    {
      title: zh ? '再改一行' : 'One more edit',
      text: zh
        ? '把 Bolt 换成 Cloud。内存缓存和持久化缓存现在都默认使用新版缓存后端。开启持久化缓存，让下次构建复用未变的结果。'
        : 'Change Bolt to Cloud. Memory and persistent caches now use the new backend by default. Enable persistent caching to reuse work across restarts.',
      pr: 17385,
    },
    {
      title: zh ? '独立的 Loader 缓存' : 'Loader caching',
      text: zh
        ? '单独调整 Loader 的缓存版本。基于资源和 Loader 标识的缓存键，还能让客户端和 SSR 构建复用同一份转换结果。'
        : 'Version a loader cache independently. Keys based on the resource and loader identity let client and server builds reuse the same transform.',
      pr: 16842,
    },
    {
      title: zh ? '更稳定的热更新' : 'Smoother hot updates',
      text: zh
        ? '从 import 切换到 require 时，热更新回调现在只刷新仍然存在的绑定，避免因引用失效而整页刷新。'
        : 'Switch from import to require. Hot update callbacks refresh only the bindings still in use, avoiding a full reload caused by stale references.',
    },
    {
      title: zh ? '重新体验' : 'Replay',
      text: '',
    },
  ];
}

// Stop chapter jumps on the result of a transformation.
export const stops = [0, 0.93, 1.95, 3.26, 4.25, 5, 6.22, 7.1, 8.18, 9.21, 10];
export const lastScene = stops.length - 1;
export const number = (index: number) => String(index).padStart(2, '0');
