it('should expose loader context APIs in parallel loaders', () => {
  expect(require('./resource?diagnostic')).toBe('diagnostic');
  const result = require('./resource');
  expect(result.threadId).toBeGreaterThan(0);
  expect(result).toEqual({
    isMainThread: false,
    threadId: expect.any(Number),
    parallel: true,
    version: 2,
    mode: 'development',
    target: expect.any(String),
    hasRootContext: true,
    hasHashFunction: true,
    envConstType: 'boolean',
    compilationHashType: 'object',
    moduleType: 'javascript/auto',
    moduleIdentifier: true,
    moduleRequest: true,
    moduleUserRequest: true,
    moduleRawRequest: './resource',
    logger: true,
    resolve: true,
    resolveMissingRecorded: true,
    getResolve: true,
    customResolvePromise: true,
    fnPublicPathResult: '/worker-fn/imported-asset.js',
    path: 'path-hash.js',
    assetPath: '[asset-hash].js',
    pathWithInfo: 'info-hash-info-hash.js',
    pathWithInfoIdentity: true,
    pathWithInfoCustom: 'from-callback',
    pathWithInfoFullhash: true,
    assetPathWithInfo: 'asset-with-info.js',
    assetPathWithInfoCustom: 'from-asset-callback',
  });
});
