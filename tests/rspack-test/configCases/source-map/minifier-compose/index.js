const fs = require('fs');
const path = require('path');
const { SourceMapConsumer } = require('source-map');

it('traces joined lines, unmapped gaps and UTF-16 columns', async () => {
  const asset = path.join(__dirname, MINIFIED_ASSET);
  const [generatedLine] = fs.readFileSync(asset, 'utf-8').split('\n', 1);
  const map = JSON.parse(fs.readFileSync(asset + '.map', 'utf-8'));
  // source-map 0.8 does not expose ignoreList through the consumer.
  expect(map.ignoreList).toEqual([0]);

  await SourceMapConsumer.with(map, null, (consumer) => {
    expect(consumer.sources).toEqual([expect.stringMatching(/original\.js$/)]);
    const [source] = consumer.sources;
    const first = 'globalThis.text = "😀"; globalThis.first = 1;';
    expect(consumer.sourceContentFor(source)).toBe(
      first + '\nglobalThis.second = 2;',
    );
    const position = (token) => {
      const column = generatedLine.indexOf(token);
      expect(column).toBeGreaterThanOrEqual(0);
      return consumer.originalPositionFor({ line: 1, column });
    };
    expect(position('unmapped').source).toBeNull();
    expect(position('gap').source).toBeNull();
    expect(position('globalThis').name).toBe('globalThis');
    expect(position('first')).toMatchObject({
      source,
      line: 1,
      column: first.indexOf('first'),
    });
    expect(position('second')).toMatchObject({
      source,
      line: 2,
      column: 'globalThis.'.length,
    });
  });
});
