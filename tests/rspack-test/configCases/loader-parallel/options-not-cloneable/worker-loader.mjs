import assert from 'node:assert/strict';

export default function () {
  assert.equal(this.parallel, true);
  assert.equal(this.target, 'web');
  assert.equal(this.cloneableValue, 'ok');
  assert.equal(this.uncloneableFn, undefined);
  assert.equal('uncloneableFn' in this, false);
  return `export default ${JSON.stringify({
    target: this.target,
    cloneableValue: this.cloneableValue,
    hasUncloneable: 'uncloneableFn' in this,
    uncloneableFn: this.uncloneableFn,
  })};`;
}
