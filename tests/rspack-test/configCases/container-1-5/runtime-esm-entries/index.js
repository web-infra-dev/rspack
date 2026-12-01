import * as runtime from '@module-federation/runtime';
import runtimeTools, * as runtimeToolsNamespace from '@module-federation/runtime-tools';

it('preserves the full named and default runtime-tools shapes', () => {
  for (const key of [
    'runtime',
    'instance',
    'initOptions',
    'bundlerRuntime',
    'attachShareScopeMap',
    'bundlerRuntimeOptions',
  ]) {
    expect(Object.hasOwn(runtimeTools, key)).toBe(true);
    expect(Object.hasOwn(runtimeToolsNamespace, key)).toBe(true);
  }
  expect(runtimeToolsNamespace.default.runtime).toBe(runtimeTools.runtime);
  expect(runtimeToolsNamespace.runtime).toBe(runtimeTools.runtime);
  for (const key of Object.keys(runtime)) {
    expect(runtimeTools.runtime[key]).toBe(runtime[key]);
  }
  for (const key of ['init', 'loadRemote', 'loadShare', 'createInstance']) {
    expect(typeof runtimeTools.runtime[key]).toBe('function');
  }
});

it('uses the ESM runtime for public APIs, shared modules and container initialization', async () => {
  expect(runtime.getInstance()).toBe(__webpack_require__.federation.instance);
  const shared = await import('shared-value');
  expect(shared.default.answer).toBe(42);
  const container = require('./remoteEntry.js');
  await container.init(__webpack_require__.S.default);
  const exposed = (await container.get('./value'))();
  expect(exposed.default).toBe(shared.default);
});
