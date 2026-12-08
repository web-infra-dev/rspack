const fs = require('fs');
const path = require('path');

it('preserves the mapped statement when minification joins two lines', () => {
  const asset = path.join(
    __dirname,
    HAS_COLUMN_MAP ? 'minifier-input-columns.js' : 'minifier-input-lines.js',
  );
  expect(fs.readFileSync(asset, 'utf-8')).toContain(
    'globalThis.first=1;globalThis.second=2',
  );
  const map = JSON.parse(fs.readFileSync(asset + '.map', 'utf-8'));
  // Both devtool settings keep column mappings for the second statement.
  expect(map.mappings.split(',').length).toBeGreaterThan(1);
  expect(map.sources).toHaveLength(1);
  expect(map.sources[0]).toMatch(/original\.js$/);
  expect(map.sourcesContent).toEqual(['globalThis.second = 2;\n']);
});
