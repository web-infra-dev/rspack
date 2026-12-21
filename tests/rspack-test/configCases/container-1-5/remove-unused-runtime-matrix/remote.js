import { formatValue } from './common.js';
import { remotePart } from './helper-remote.js';

it('should run remote entry with federation runtime alongside split chunks and production optimizations', async () => {
  expect(__webpack_require__.federation).toBeDefined();
  const [remote, shared] = await Promise.all([
    import('remote/mod'),
    import('shared-lib'),
  ]);
  expect(formatValue(remotePart, `${remote.default}+${shared.default}`)).toBe(
    'remote-helper:shared-common-module:remote-value+shared-fallback-value',
  );
});
