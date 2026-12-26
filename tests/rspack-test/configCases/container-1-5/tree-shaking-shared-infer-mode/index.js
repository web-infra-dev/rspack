const fs = require('fs');
const path = require('path');

__webpack_require__.p = 'PUBLIC_PATH';
it('should resolve relative and package runtime plugins from the project', () => {
  const { plugins } = __webpack_require__.federation.initOptions;
  expect(plugins[0].name).toBe('proxy-shared-asset');
  expect(plugins[1].name).toBe('package-plugin');
});

it('should load tree shaking shared via set "runtime-infer" mode', async () => {
  const app = await import('./App.js');
  expect(app.default()).toEqual(
    'default Uilib has Button, List, Badge exports not tree shaking, and ui-lib-es Button value is Button should tree shaking',
  );

  const bundlePath = path.join(__dirname, 'node_modules_ui-lib_index_js.js');
  const bundleContent = fs.readFileSync(bundlePath, 'utf-8');
  expect(bundleContent).toContain('Button');
  expect(bundleContent).toContain('Badge');
  expect(bundleContent).toContain('List');

  const uiLibShared =
    __FEDERATION__.__SHARE__['tree_shaking_share'].default['ui-lib'][
      '1.0.0'
    ];
  expect(uiLibShared.loaded).toEqual(undefined);
  expect(uiLibShared.treeShaking.loaded).toEqual(true);
  expect(Object.keys(uiLibShared.treeShaking.lib()).sort()).toEqual([
    'Button',
    'default',
  ]);

  const uiLibFallback = (await uiLibShared.get())();
  expect(Object.keys(uiLibFallback).sort()).toEqual([
    'Badge',
    'Button',
    'List',
    'default',
  ]);

  const uiLibESBundlePath = path.join(
    __dirname,
    'node_modules_ui-lib-es_index_js.js',
  );
  const uiLibESBundleContent = fs.readFileSync(uiLibESBundlePath, 'utf-8');
  expect(uiLibESBundleContent).toContain('Button');
  expect(uiLibESBundleContent).not.toContain('Badge');
  expect(uiLibESBundleContent).not.toContain('List');

  const uiLibESShared =
    __FEDERATION__.__SHARE__['tree_shaking_share'].default['ui-lib-es'][
      '1.0.0'
    ];
  expect(uiLibESShared.loaded).toEqual(undefined);
  expect(uiLibESShared.treeShaking.loaded).toEqual(true);

  expect(Object.keys(uiLibESShared.treeShaking.lib()).sort()).toEqual(['Button']);

  const esFallback = (await uiLibESShared.get())();
  expect(Object.keys(esFallback).sort()).toEqual(['Badge', 'Button', 'List']);
});

it('should tree shaking ui-lib-dynamic-specific-export correctly', async () => {
  const { dynamicUISpecificExport } = await import('./App.js');
  expect(await dynamicUISpecificExport()).toEqual(
    'dynamic Uilib has List exports tree shaking',
  );

  const bundlePath = path.join(
    __dirname,
    'node_modules_ui-lib-dynamic-specific-export_index_js.js',
  );
  const bundleContent = fs.readFileSync(bundlePath, 'utf-8');
  expect(bundleContent).toContain('List');
  expect(bundleContent).not.toContain('Button');
  expect(bundleContent).not.toContain('Badge');
});

// different from webpack, webpack can not tree shaking dynamic import
it('should tree shaking ui-lib-dynamic-default-export', async () => {
  const { dynamicUIDefaultExport } = await import('./App.js');
  expect(await dynamicUIDefaultExport()).toEqual(
    'dynamic Uilib has List exports tree shaking',
  );

  const bundlePath = path.join(
    __dirname,
    'node_modules_ui-lib-dynamic-default-export_index_js.js',
  );
  const bundleContent = fs.readFileSync(bundlePath, 'utf-8');
  expect(bundleContent).toContain('List');
  expect(bundleContent).not.toContain('Button');
  expect(bundleContent).not.toContain('Badge');
});

it('should not tree shaking ui-lib-side-effect if not set sideEffect:false ', async () => {
  const { dynamicUISideEffectExport } = await import('./App.js');
  expect(await dynamicUISideEffectExport()).toEqual(
    'dynamic Uilib has List exports not tree shaking',
  );

  const bundlePath = path.join(
    __dirname,
    'node_modules_ui-lib-side-effect_index_js.js',
  );
  const bundleContent = fs.readFileSync(bundlePath, 'utf-8');
  expect(bundleContent).toContain('List');
  expect(bundleContent).toContain('Button');
  expect(bundleContent).toContain('Badge');
});

it('should keep every export when the whole namespace is referenced next to a named export', async () => {
  const { awaitedNamespace, awaitedCommonJs, wholeNamespace } =
    await import('./App.js');
  expect(await awaitedNamespace()).toEqual(['Button', 'List']);
  expect(await awaitedCommonJs()).toEqual('List');
  expect(wholeNamespace()).toEqual([
    ['Badge', 'Button', 'List'],
    'Button',
    'List',
  ]);

  const { usedExports } = __webpack_require__.federation;
  for (const name of ['ui-lib-awaited-namespace', 'ui-lib-whole-namespace']) {
    expect(usedExports[name]).toEqual(['Badge', 'Button', 'List']);
  }
  expect(usedExports['ui-lib-awaited-cjs']).toEqual([
    'Badge',
    'Button',
    'List',
    'default',
  ]);
  expect(usedExports['ui-lib-whole-namespace-alias']).toEqual(['List']);
});

it('should only report the used exports of a CommonJS module that is imported as default', async () => {
  const { commonJsDefault } = await import('./App.js');
  expect(commonJsDefault()).toEqual('List');
  expect(__webpack_require__.federation.usedExports['ui-lib-cjs']).toEqual([
    'List',
    'default',
  ]);
});

it('should inject usedExports into entry chunk by default', async () => {
  expect(
    __webpack_require__.federation.usedExports['ui-lib'].sort(),
  ).toEqual(['Button', 'default']);
});

it('should inject usedExports into manifest and stats if enable manifest', async () => {
  const { Button } = await import('ui-lib');
  expect(Button).toEqual('Button');

  const statsPath = path.join(__dirname, 'mf-stats.json');
  const statsContent = JSON.parse(fs.readFileSync(statsPath, 'utf-8'));
  expect(
    JSON.stringify(
      statsContent.shared.find((s) => s.name === 'ui-lib').usedExports.sort(),
    ),
  ).toEqual(JSON.stringify(['Button', 'default']));
});

it('should tree shaking scope-sc ui-lib correctly', async () => {
  const { scopeScUILib } = await import('./App.js');
  expect(scopeScUILib()).toEqual('scope-sc Uilib has Button, List, Badge');

  const bundlePath = path.join(
    __dirname,
    'node_modules_scope-sc_ui-lib_index_js.js',
  );
  const bundleContent = fs.readFileSync(bundlePath, 'utf-8');
  expect(bundleContent).toContain('Button');
  expect(bundleContent).toContain('default');
});
