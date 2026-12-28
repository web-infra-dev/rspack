import { getInstance, loadRemote } from '@module-federation/runtime';

it('should retain federation runtime when entry directly imports @module-federation/runtime', () => {
  expect(__webpack_require__.federation).toBeDefined();
  expect(typeof getInstance).toBe('function');
  expect(typeof loadRemote).toBe('function');
});
