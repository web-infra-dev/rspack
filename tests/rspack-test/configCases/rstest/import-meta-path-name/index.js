const fs = require('fs');
const path = require('path');

const sourceDir = path.resolve(
  __dirname,
  '../../../../configCases/rstest/import-meta-path-name/src',
);
const entryFile = path.resolve(sourceDir, 'index.js');
const nestedDir = path.resolve(sourceDir, 'nested');
const helperFile = path.resolve(nestedDir, 'helper.js');

it('replaces destructured import.meta.dirname and import.meta.filename in ESM', () => {
  const content = fs.readFileSync(path.resolve(__dirname, 'esm.mjs'), 'utf-8');

  expect(content).not.toContain('import.meta.dirname');
  expect(content).not.toContain('import.meta.filename');
  expect(content).toContain(`dirname: ${JSON.stringify(sourceDir)}`);
  expect(content).toContain(`filename: ${JSON.stringify(entryFile)}`);
  expect(content).toContain(`dirname: ${JSON.stringify(nestedDir)}`);
  expect(content).toContain(`filename: ${JSON.stringify(helperFile)}`);
});

it('replaces destructured import.meta.dirname and import.meta.filename in CJS', () => {
  const result = eval('require')(path.resolve(__dirname, 'cjs.js'));

  expect(result.entry).toEqual({ dirname: sourceDir, file: entryFile });
  expect(result.helper).toEqual({ dirname: nestedDir, file: helperFile });
});
