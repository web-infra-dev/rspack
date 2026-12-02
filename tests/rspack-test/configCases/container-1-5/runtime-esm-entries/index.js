import runtimeDefault, * as runtime from '@module-federation/runtime';
import runtimeTools, * as runtimeToolsNamespace from '@module-federation/runtime-tools';
import federation, * as bundlerRuntimeNamespace from '@module-federation/webpack-bundler-runtime';

it('preserves full named runtime exports and default.runtime interop', () => {
  for (const key of [
    'runtime',
    'instance',
    'initOptions',
    'bundlerRuntime',
    'attachShareScopeMap',
    'bundlerRuntimeOptions',
  ]) {
    expect(Object.hasOwn(federation, key)).toBe(true);
    expect(Object.hasOwn(bundlerRuntimeNamespace, key)).toBe(true);
  }
  expect(bundlerRuntimeNamespace.default.runtime).toBe(federation.runtime);
  expect(bundlerRuntimeNamespace.runtime).toBe(federation.runtime);
  expect(federation.bundlerRuntime).toBe(
    __webpack_require__.federation.bundlerRuntime,
  );
  expect(runtimeToolsNamespace.default).toBe(runtimeTools);
  for (const key of Object.keys(runtimeDefault)) {
    expect(runtimeDefault[key]).toBe(runtime[key]);
    expect(federation.runtime[key]).toBe(runtime[key]);
    expect(runtimeTools[key]).toBe(runtime[key]);
    expect(runtimeToolsNamespace[key]).toBe(runtime[key]);
  }
  for (const key of ['init', 'loadRemote', 'loadShare', 'createInstance']) {
    expect(typeof federation.runtime[key]).toBe('function');
  }
});

it('preserves public APIs, shared modules and container initialization', async () => {
  expect(runtime.getInstance()).toBe(__webpack_require__.federation.instance);
  const shared = await import('shared-value');
  expect(shared.default.answer).toBe(42);
  const container = require('./remoteEntry.js');
  await container.init(__webpack_require__.S.default);
  const exposed = (await container.get('./value'))();
  expect(exposed.default).toBe(shared.default);
});
