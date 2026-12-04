import assert from 'node:assert/strict';
import { threadId } from 'node:worker_threads';

export default function (source) {
  this.cacheable(false);
  assert.equal(this.parallel, true);
  const { tag, format, compilerThreadId } = this.getOptions();
  assert.notEqual(threadId, compilerThreadId);
  const formatted = format(tag, threadId);
  this._module.buildInfo.workerTag = `${tag}:${threadId}`;
  return `export default ${JSON.stringify({
    kind: 'bridge',
    formatted,
    loaderThreadId: threadId,
    source: source.trim(),
  })};`;
}
