export default function () {
  const callback = this.async();
  const mode = this.resourceQuery;

  if (mode === '?promise') {
    this.importModule(this.resourcePath, {}).then(
      (exports) => {
        callback(
          null,
          `module.exports = ${JSON.stringify({
            isPromise: exports instanceof Promise,
            value: exports,
          })};`,
        );
      },
      (err) => callback(err),
    );
    return;
  }

  this.importModule(this.resourcePath, {}, (err, exports) => {
    if (err) {
      callback(err);
      return;
    }

    if (exports instanceof Promise && mode === '?settled') {
      exports.then(
        (value) => {
          callback(
            null,
            `module.exports = ${JSON.stringify({
              isPromise: true,
              settledValue: value,
            })};`,
          );
        },
        (reason) => callback(reason),
      );
      return;
    }

    callback(
      null,
      `module.exports = ${JSON.stringify({
        isPromise: exports instanceof Promise,
        typeofExports: typeof exports,
      })};`,
    );
  });
}
