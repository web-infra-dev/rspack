const { execFileSync } = require('child_process');
const fs = require('fs');
const path = require('path');
const { pathToFileURL } = require('url');

const sourceDir = path.resolve(
  __dirname,
  '../../../../configCases/rstest/import-meta-path-name/src',
);
const entryFile = path.resolve(sourceDir, 'index.js');
const nestedDir = path.resolve(sourceDir, 'nested');
const helperFile = path.resolve(nestedDir, 'helper.js');

const assertModulePaths = (actual, expectedDir, expectedFile) => {
  const expectedUrl = pathToFileURL(expectedFile).href;
  expect(actual).toEqual({
    directDir: expectedDir,
    directFile: expectedFile,
    dirname: expectedDir,
    filename: expectedFile,
    renamedDir: expectedDir,
    renamedFile: expectedFile,
    url: expectedUrl,
    defaultDir: expectedDir,
    defaultFile: expectedFile,
  });
};

for (const filename of ['esm.mjs', 'esmConcat.mjs']) {
  it(`replaces destructured import.meta.dirname and import.meta.filename per source module in ${filename}`, () => {
    const bundlePath = path.resolve(__dirname, filename);
    const content = fs.readFileSync(bundlePath, 'utf-8');

    expect(content).not.toContain('import.meta.dirname');
    expect(content).not.toContain('import.meta.filename');

    const stdout = execFileSync(
      process.execPath,
      [
        '--input-type=module',
        '--eval',
        `const mod = await import(${JSON.stringify(pathToFileURL(bundlePath).href)}); console.log(JSON.stringify({ entry: mod.entry, helper: mod.helper }));`,
      ],
      { encoding: 'utf-8' },
    );
    const result = JSON.parse(stdout);
    assertModulePaths(result.entry, sourceDir, entryFile);
    assertModulePaths(result.helper, nestedDir, helperFile);
  });
}

it('replaces destructured import.meta.dirname and import.meta.filename per source module in cjs.js', () => {
  const bundlePath = path.resolve(__dirname, 'cjs.js');
  const content = fs.readFileSync(bundlePath, 'utf-8');

  expect(content).not.toContain('import.meta.dirname');
  expect(content).not.toContain('import.meta.filename');

  const result = eval('require')(bundlePath);
  assertModulePaths(result.entry, sourceDir, entryFile);
  assertModulePaths(result.helper, nestedDir, helperFile);
});
