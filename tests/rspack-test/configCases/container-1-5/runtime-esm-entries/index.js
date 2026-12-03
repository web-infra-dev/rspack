import runtimeDefault, { getInstance } from '@module-federation/runtime';
import bundler from '@module-federation/webpack-bundler-runtime';

it('shares the aliased bundler runtime with the generated bootstrap', async () => {
  expect((await import('shared-value')).default.answer).toBe(42);
  const injected = __webpack_require__.federation;
  const commonjs = require('@module-federation/webpack-bundler-runtime');
  expect(bundler.bundlerRuntime).toBe(injected.bundlerRuntime);
  expect(commonjs.bundlerRuntimeOptions).toBe(injected.bundlerRuntimeOptions);
  expect(runtimeDefault.getInstance).toBe(getInstance);
  expect(getInstance()).toBe(injected.instance);
});
