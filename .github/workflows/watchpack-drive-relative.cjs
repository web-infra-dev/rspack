const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { once } = require('node:events');
const { setTimeout: delay } = require('node:timers/promises');

assert.equal(process.platform, 'win32');
const original = process.cwd();
const base = fs.mkdtempSync(path.join(os.tmpdir(), 'wp-drive-'));
const drive = path.parse(base).root.slice(0, 2);
assert.match(drive, /^[a-z]:$/i);

async function run(name, both) {
  const Watchpack = require(name);
  const version = require(name + '/package.json').version;
  const parent = path.join(base, name + (both ? '-both' : '-parent-only'));
  const cwd = path.join(parent, 'src');
  const parentFile = path.join(parent, 'entry.js');
  const localFile = path.join(cwd, 'entry.js');
  fs.mkdirSync(cwd, { recursive: true });
  fs.writeFileSync(parentFile, 'PARENT');
  if (both) fs.writeFileSync(localFile, 'LOCAL');
  process.chdir(cwd);
  const input = drive + '..\\entry.js';
  const stripped = drive + 'entry.js';
  assert.equal(path.resolve(input), parentFile);
  assert.equal(path.resolve(stripped), localFile);
  const read = file => fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : 'MISSING';
  console.log('FIXTURE', { version, cwd, both, input, value: read(input), stripped, other: read(stripped) });
  const subscriptions = [];
  let phase = 'initial';
  function subscribe(id, file, options) {
    const wp = new Watchpack({ aggregateTimeout: 60, ...options });
    const changes = [];
    const ready = once(wp, 'ready', { signal: AbortSignal.timeout(15000) });
    wp.on('change', (reported, mtime, reason, kind) => {
      changes.push({ phase, reported, value: read(reported), kind });
    });
    wp.on('remove', reported => changes.push({ phase, reported, kind: 'remove' }));
    subscriptions.push({ id, wp, changes, ready });
    wp.watch({ files: [file] });
  }
  try {
    subscribe('parent-control', parentFile, {});
    subscribe('local-control', localFile, {});
    for (const followSymlinks of [false, true]) {
      subscribe('input-' + followSymlinks, input, { followSymlinks });
      subscribe('stripped-' + followSymlinks, stripped, { followSymlinks });
      subscribe('cwd-input-' + followSymlinks, input, { cwd, followSymlinks });
    }
    await Promise.all(subscriptions.map(s => s.ready));
    await delay(300);
    const steps = both ? ['local', 'parent', 'local', 'parent'] : ['parent', 'parent'];
    for (const [index, target] of steps.entries()) {
      phase = target + '-' + index;
      const file = target === 'parent' ? parentFile : localFile;
      fs.appendFileSync(file, '-' + index);
      await delay(1300);
      const detected = subscriptions.filter(s => s.changes.some(e => e.phase === phase && e.kind !== 'remove')).map(s => s.id);
      console.log('OBSERVED', version, both ? 'both' : 'parent-only', phase, detected.join(','));
      assert(detected.includes(target + '-control'), 'absolute control missed ' + phase);
      assert(!detected.includes(target === 'parent' ? 'local-control' : 'parent-control'), 'unrelated control fired');
    }
    for (const { id, changes } of subscriptions) {
      console.log('EVENTS', version, both ? 'both' : 'parent-only', id, JSON.stringify(changes));
    }
  } finally {
    for (const { wp } of subscriptions) wp.close();
    process.chdir(original);
  }
}
(async () => {
  console.log('ENV', process.platform, process.version, drive);
  for (const name of ['wp281', 'wp290']) {
    for (const both of [false, true]) await run(name, both);
  }
  fs.rmSync(base, { recursive: true });
  console.log('ALL CONTROLS PASSED');
})().catch(error => { console.error(error); process.exitCode = 1; });
