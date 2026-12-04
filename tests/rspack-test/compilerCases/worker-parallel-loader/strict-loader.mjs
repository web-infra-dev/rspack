import assert from 'node:assert/strict';
import { threadId } from 'node:worker_threads';

export default function (source) {
  this.cacheable(false);
  assert.equal(this.parallel, true);
  const { tag, compilerThreadId } = this.getOptions();
  assert.notEqual(threadId, compilerThreadId);
  return `export default ${JSON.stringify({
    kind: 'strict',
    tag,
    loaderThreadId: threadId,
    source: source.trim(),
  })};`;
}
