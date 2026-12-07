import assert from 'node:assert/strict';
import { isMainThread } from 'node:worker_threads';

export default function () {
  assert.equal(isMainThread, true);
  assert.equal(this.parallel, undefined);
  const currentLoaderParallel = this.loaders[this.loaderIndex].parallel;
  assert.equal(currentLoaderParallel, false);
  const { nested } = this.getOptions();
  assert.equal(typeof nested.transform, 'function');
  return `export default ${JSON.stringify({
    parallel: currentLoaderParallel,
    isMainThread,
    transformed: nested.transform('ok'),
  })};`;
}
