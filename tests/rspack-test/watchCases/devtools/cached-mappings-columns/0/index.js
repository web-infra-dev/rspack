const fs = require('fs');
const { SourceMapConsumer } = require('source-map');

it('relocates cached mappings and names after earlier code grows', async () => {
  expect(require('./change')).toBe(WATCH_STEP);
  const values = [require('./mapped-a'), require('./mapped-b'), require('./mapped-c'), require('./mapped-d')];
  const lines = fs.readFileSync(__filename, 'utf8').split('\n');
  const map = JSON.parse(fs.readFileSync(__filename + '.map', 'utf8'));
  for (const name of ['shared', 'gamma']) {
    expect(map.names.filter(value => value === name)).toHaveLength(1);
  }
  await SourceMapConsumer.with(map, null, consumer => {
    const names = [
      ['alpha', 'alpha', 'shared'],
      [null, 'beta', 'gamma'],
      [null, 'gamma', 'shared'],
      ['shared', 'gamma', 'shared'],
    ];
    for (const [i, value] of values.entries()) {
      const line = lines.findIndex(text => text.includes("module.exports = '" + value + "'")) + 1;
      expect(line).toBeGreaterThan(0);
      expect(consumer.originalPositionFor({ line: line - 1, column: 0 })).toMatchObject({
        line: 1,
        column: 0,
        name: names[i][0],
      });
      for (const [j, column] of [0, 17].entries()) {
        expect(consumer.originalPositionFor({ line, column })).toMatchObject({
          source: expect.stringContaining(value + '.js'),
          line: 2,
          column,
          name: names[i][j + 1],
        });
      }
    }
  });
});
