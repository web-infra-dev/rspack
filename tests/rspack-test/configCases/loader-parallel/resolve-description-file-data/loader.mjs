/** @type {import('@rspack/core').LoaderDefinition} */
export default function () {
  const callback = this.async();
  const getResolve = this.getResolve();

  this.resolve(this.context, 'dep-pkg', (err, _res, req) => {
    if (err) {
      callback(err);
      return;
    }

    getResolve(this.context, 'dep-pkg', (err2, _res2, req2) => {
      if (err2) {
        callback(err2);
        return;
      }

      getResolve(this.context, 'dep-pkg').then(
        (promiseRes) => {
          callback(
            null,
            `module.exports = ${JSON.stringify({
              resolveName: req?.descriptionFileData?.name,
              resolveType: req?.descriptionFileData?.type,
              getResolveName: req2?.descriptionFileData?.name,
              getResolveType: req2?.descriptionFileData?.type,
              promiseResEndsWithIndex:
                typeof promiseRes === 'string' &&
                promiseRes.endsWith('index.js'),
            })}`,
          );
        },
        (promiseErr) => callback(promiseErr),
      );
    });
  });
}
