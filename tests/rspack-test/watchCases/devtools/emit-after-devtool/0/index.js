it('emits changes to both the bundle and its map after DevTool', () => {
  const map = require('fs').readFileSync(__filename + '.map', 'utf8');
  expect(JSON.parse(map).sourceRoot).toBe(__STATS__.hash);
  expect(require('./step')).toBe(WATCH_STEP);
});
