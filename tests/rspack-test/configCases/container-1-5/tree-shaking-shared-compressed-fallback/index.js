const fs = require('fs');
const path = require('path');

const discoverVersions = () => Promise.all([import('ui-lib'), import('dep')]);

it('should build shared fallbacks whose original asset is deleted after compression', () => {
  expect(typeof discoverVersions).toBe('function');

  const fallbacks = __webpack_require__.federation.sharedFallback['ui-lib'];
  expect(fallbacks.map(([, version]) => version).sort()).toEqual([
    '1.0.0',
    '2.0.0',
  ]);
  for (const [entry] of fallbacks) {
    expect(path.posix.basename(entry)).toBe('share-entry.js');
    expect(fs.existsSync(path.join(__dirname, entry))).toBe(false);
    expect(fs.existsSync(path.join(__dirname, `${entry}.gz`))).toBe(true);
  }
});
