const fs = require('fs');
const path = require('path');
const { SourceMapConsumer } = require('source-map');

it('traces joined lines, unmapped gaps and UTF-16 columns', async () => {
  const asset = path.join(
    __dirname,
    HAS_COLUMN_MAP ? 'minifier-input-columns.js' : 'minifier-input-lines.js',
  );
  const code = fs.readFileSync(asset, 'utf-8');
  const map = JSON.parse(fs.readFileSync(asset + '.map', 'utf-8'));
  expect(map.sources).toHaveLength(1);
  expect(map.sources[0]).toMatch(/original\.js$/);
  expect(map.ignoreList).toEqual([0]);
  const first = 'globalThis.text = "😀"; globalThis.first = 1;';
  expect(map.sourcesContent).toEqual([first + '\nglobalThis.second = 2;']);
  await SourceMapConsumer.with(map, null, (consumer) => {
    const position = (token) => {
      const column = code.indexOf(token);
      expect(column).toBeGreaterThanOrEqual(0);
      return consumer.originalPositionFor({ line: 1, column });
    };
    expect(position('unmapped').source).toBeNull();
    expect(position('gap').source).toBeNull();
    expect(position('globalThis').name).toBe('globalThis');
    expect(position('first')).toMatchObject({
      source: map.sources[0],
      line: 1,
      column: first.indexOf('first'),
    });
    expect(position('second')).toMatchObject({
      source: map.sources[0],
      line: 2,
      column: 'globalThis.'.length,
    });
  });
});
