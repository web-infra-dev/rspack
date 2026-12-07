const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const assert = require('node:assert/strict');
const {setTimeout: sleep} = require('node:timers/promises');
const {NativeWatcher} = require('../probe-binding/rspack.win32-x64-msvc.node');

async function wait(predicate, timeout = 5000) {
  const start = Date.now();
  while (!predicate() && Date.now() - start < timeout) await sleep(10);
  return predicate();
}

async function probe(watchSibling) {
  const root = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), 'rspack-win-watch-'));
  const child = path.join(root, 'child');
  const scanned = path.join(root, 'scanned.js');
  const inner = path.join(child, 'inner-probe');
  const outer = path.join(root, 'outer-probe');
  fs.mkdirSync(child);
  fs.writeFileSync(scanned, '');
  const watcher = new NativeWatcher({});
  const raw = [];
  try {
    watcher.watch([watchSibling ? [path.join(root,'sibling')] : [], []], [[root, child], []], [[], []], BigInt(Date.now()), (err) => { assert.ifError(err); watcher.pause(); }, e => raw.push(e));
    assert(await wait(() => watcher.collectTimeInfoEntries().fileTimestamps.entries.some(e => e.path === scanned)));
    fs.writeFileSync(outer,'out');
    fs.writeFileSync(inner,'in');
    const saw = (file) => raw.some(e => e.path === file);
    assert(await wait(() => saw(inner)), 'watch on the child was not ready');
    const parentCovered = await wait(() => saw(outer), 1500);
    fs.unlinkSync(inner);
    fs.rmdirSync(child);
    const removed = () => raw.some(e => e.path === child && e.mtime === null);
    const realRemoval = await wait(removed, 2500);
    watcher.triggerEvent('remove', child);
    const afterInjection = await wait(removed);
    console.log(JSON.stringify({ watchSibling, parentCovered, realRemoval, afterInjection, raw:raw.map(e=>[e.kind, path.relative(root,e.path),e.mtime]) }));
    assert(afterInjection);
    return {parentCovered,realRemoval};
  } finally {
    await watcher.close();
    fs.rmSync(root, {recursive:true,force:true});
  }
}
(async () => {
  console.log(process.version, process.platform);
  for (const watchSibling of [false, true, false, true]) {
    const observed = await probe(watchSibling);
    assert.equal(observed.parentCovered, watchSibling);
    assert.equal(observed.realRemoval, watchSibling);
  }
})().catch(e=>{console.error(e);process.exitCode=1});
