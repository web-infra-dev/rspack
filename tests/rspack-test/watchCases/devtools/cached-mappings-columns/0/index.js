const fs = require('fs');
const { SourceMapConsumer } = require('source-map');

it('relocates cached mappings and names after earlier code grows', async () => {
  expect(require('./change')).toBe(WATCH_STEP);
  const cases = [
    [require('./mapped-a'), 'alpha', 'alpha', 'shared'],
    [require('./mapped-b'), null, 'beta', 'gamma'],
    [require('./mapped-c'), null, 'gamma', 'shared'],
    [require('./mapped-d'), 'shared', 'gamma', 'shared'],
  ];
  const lines = fs.readFileSync(__filename, 'utf8').split('\n');
  const map = JSON.parse(fs.readFileSync(__filename + '.map', 'utf8'));
  for (const name of ['shared', 'gamma']) {
    expect(map.names.filter(value => value === name)).toHaveLength(1);
  }
  await SourceMapConsumer.with(map, null, consumer => {
    for (const [value, firstLineName, startName, endName] of cases) {
      const line = lines.findIndex(text => text.includes("module.exports = '" + value + "'")) + 1;
      expect(line).toBeGreaterThan(0);
      expect(consumer.originalPositionFor({ line: line - 1, column: 0 })).toMatchObject({
        line: 1,
        column: 0,
        name: firstLineName,
      });
      for (const [column, name] of [[0, startName], [17, endName]]) {
        expect(consumer.originalPositionFor({ line, column })).toMatchObject({
          source: expect.stringContaining(value + '.js'),
          line: 2,
          column,
          name,
        });
      }
    }
  });
});
