const fs = require('fs');
const path = require('path');

const discoverVersions = () => Promise.all([import('ui-lib'), import('dep')]);

it('should publish the emitted filename of every shared fallback to the runtime', () => {
  expect(typeof discoverVersions).toBe('function');

  const fallbacks = __webpack_require__.federation.sharedFallback['ui-lib'];
  for (const [entry] of fallbacks) {
    expect(path.posix.basename(entry)).toMatch(/^shared\.[0-9a-f]+\.js$/);
  }

  const fallbackValues = Object.fromEntries(
    fallbacks.map(([entry, version, globalName]) => {
      const container = eval('require')(`./${entry}`)[globalName];
      return [version, container.get()().value];
    }),
  );
  expect(fallbackValues).toEqual({
    '1.0.0': 'direct-1',
    '2.0.0': 'nested-2',
  });
});

it('should publish the emitted filename of the shared fallback to the manifest and stats', () => {
  const fallbacks = __webpack_require__.federation.sharedFallback['ui-lib'];

  for (const filename of [`${CASE_NAME}.json`, `${CASE_NAME}-stats.json`]) {
    const { shared } = JSON.parse(
      fs.readFileSync(path.join(__dirname, filename), 'utf-8'),
    );
    expect(shared.length).toBeGreaterThan(0);
    for (const { version, fallback } of shared) {
      const [entry] = fallbacks.find((item) => item[1] === version);
      expect(fallback).toBe(entry);
    }
  }
});
