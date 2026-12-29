const fs = require('fs');
const { SourceMapConsumer } = require('source-map');

it('keeps one unnamed mapping per line after earlier code grows', async () => {
  expect(require('./change')).toBe(WATCH_STEP);
  const values = [require('./mapped-a'), require('./mapped-b'), require('./mapped-c')];
  const lines = fs.readFileSync(__filename, 'utf8').split('\n');
  const map = JSON.parse(fs.readFileSync(__filename + '.map', 'utf8'));
  expect(map.names).toEqual([]);
  await SourceMapConsumer.with(map, null, consumer => {
    for (const value of values) {
      const line = lines.findIndex(text => text.includes("module.exports = '" + value + "'")) + 1;
      expect(line).toBeGreaterThan(1);
      const sources = value === 'mapped-c' ? ['mapped-b', 'mapped-a'] : [value, value];
      for (const [i, source] of sources.entries()) {
        expect(consumer.originalPositionFor({ line: line - 1 + i, column: 17 })).toMatchObject({
          source: expect.stringContaining(source + '.js'),
          line: i + 1,
          column: 0,
          name: null,
        });
      }
    }
  });
});
