import { getInstance } from '@module-federation/runtime';

it('uses the ESM runtime for public APIs, shared modules and container initialization', async () => {
  expect(getInstance()).toBe(__webpack_require__.federation.instance);
  const shared = await import('shared-value');
  expect(shared.default.answer).toBe(42);
  const container = require('./remoteEntry.js');
  await container.init(__webpack_require__.S.default);
  const exposed = (await container.get('./value'))();
  expect(exposed.default).toBe(shared.default);
});
