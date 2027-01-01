const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const assert = require('node:assert/strict');
const versions = [
  [require('enhanced-resolve/package.json').version, require('enhanced-resolve')],
  ['main@4b30474', require('../../enhanced-resolve-main')],
];
assert.equal(process.platform, 'win32');
const original = process.cwd();
const root = fs.mkdtempSync(path.join(os.tmpdir(), 'er-drive-'));
const drive = path.parse(root).root.slice(0, 2);
assert.match(drive, /^[A-Z]:$/i);
console.log('ENV', process.platform, process.version, drive);

async function run(api, sync, symlinks, cwd, request, trace) {
  const resolver = api.ResolverFactory.createResolver({
    fileSystem: fs, useSyncFileSystemCalls: sync, symlinks,
  });
  const steps = new Set();
  resolver.hooks.resolveStep.tap('Trace', hook => steps.add(hook.name));
  const ctx = { fileDependencies: new Set(), missingDependencies: new Set() };
  let result;
  try {
    result = sync ? resolver.resolveSync({}, cwd, request, ctx)
      : await new Promise((resolve, reject) => {
          resolver.resolve({}, cwd, request, ctx, (err, value) => err ? reject(err) : resolve(value));
        });
  } catch (err) {
    if (!err.message.startsWith("Can't resolve")) throw err;
    if (trace) console.log('TRACE', err.message, err.details, [...steps], [...ctx.fileDependencies]);
    return 'NOT_FOUND';
  }
  assert.equal(typeof result, 'string');
  const value = fs.readFileSync(result, 'utf8');
  if (trace) console.log('RESOLVED', request, result, value);
  return value;
}

async function main() {
  for (const both of [false, true]) {
    const parent = path.join(root, both ? 'both' : 'parent-only');
    const cwd = path.join(parent, 'src');
    fs.mkdirSync(path.join(cwd, 'node_modules'), { recursive: true });
    fs.writeFileSync(path.join(parent, 'entry.js'), 'PARENT');
    if (both) fs.writeFileSync(path.join(cwd, 'entry.js'), 'LOCAL');
    process.chdir(cwd);
    const target = drive + '..\\entry.js';
    const stripped = drive + 'entry.js';
    assert.equal(fs.readFileSync(target, 'utf8'), 'PARENT');
    assert.equal(fs.existsSync(stripped), both);
    if (both) assert.equal(fs.readFileSync(stripped, 'utf8'), 'LOCAL');
    console.log('FIXTURE', cwd, target, 'PARENT', stripped, both ? 'LOCAL' : 'MISSING');
    const cases = [target, drive + '../entry.js', stripped, '../entry.js', cwd + '\\..\\entry.js', './entry.js'];
    for (const [version, api] of versions) {
      const parser = api.ResolverFactory.createResolver({ fileSystem: fs });
      console.log('CLASSIFICATION', version, cases.map(req => [req, parser.parse(req).module]));
      for (const symlinks of [true, false]) {
        const rows = [];
        for (const sync of [true, false]) {
          const results = [];
          for (const request of cases) {
            results.push(await run(api, sync, symlinks, cwd, request, request === target && sync && symlinks));
          }
          console.log('RESULT', version, both ? 'both' : 'parent-only', sync ? 'sync' : 'async', 'symlinks=' + symlinks, JSON.stringify(Object.fromEntries(cases.map((item, i) => [item, results[i]]))));
          assert.deepEqual(results.slice(3), ['PARENT', 'PARENT', both ? 'LOCAL' : 'NOT_FOUND']);
          rows.push(results);
        }
        assert.deepEqual(rows[0], rows[1]);
      }
    }
  }
  console.log('ALL CONTROLS PASSED');
}
main().finally(() => {
  process.chdir(original);
  fs.rmSync(root, { recursive: true });
}).catch(error => { console.error(error); process.exitCode = 1; });
