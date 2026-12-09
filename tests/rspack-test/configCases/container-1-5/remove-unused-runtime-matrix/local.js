import { formatValue } from './common.js';
import { localPart } from './helper-local.js';

it('should run local entry without federation runtime alongside split chunks and production optimizations', async () => {
  expect(__webpack_require__.federation).toBeUndefined();
  const shared = await import('shared-lib');
  expect(formatValue(localPart, shared.default)).toBe(
    'local-helper:shared-common-module:shared-fallback-value',
  );
});
