module.exports = function (
  this: { emitError(error: Error): void },
  source: string,
) {
  const detailed = new Error('Error with details');
  detailed.stack = 'detail one\ndetail two\ndetail three';
  this.emitError(detailed);

  const plain = new Error('Error without details');
  delete plain.stack;
  this.emitError(plain);

  return source;
};
