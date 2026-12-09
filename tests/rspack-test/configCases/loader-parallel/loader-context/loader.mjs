import { join } from 'node:path';
import { isMainThread, threadId } from 'node:worker_threads';

/** @type {import('@rspack/core').LoaderDefinition} */
export default async function () {
  if (this.resourceQuery === '?diagnostic') {
    this.cacheable(false);
    this.experiments.emitDiagnostic({
      severity: 'warning',
      message: 'parallel loader diagnostic warning',
    });
    return 'module.exports = "diagnostic";';
  }

  const logger = this.getLogger('parallel-loader');
  const getResolve = this.getResolve();
  const customResolve = this.getResolve({
    alias: {
      '@dep': join(this.context, 'dependency.js'),
    },
  });
  const compilation = this._compilation;

  const path = compilation.getPath((data) => {
    data.hash = 'path-hash';
    return '[fullhash].js';
  });
  const assetPath = compilation.getAssetPath(
    ({ hash }) => `[${hash}].js`,
    { hash: 'asset-hash' },
  );

  let callbackInfo;
  const pathWithInfo = compilation.getPathWithInfo(
    ({ hash }, info) => {
      callbackInfo = info;
      info.custom = 'from-callback';
      info.fullhash = 'from-callback';
      return `[fullhash]-${hash}.js`;
    },
    { hash: 'info-hash' },
  );
  const assetPathWithInfo = compilation.getAssetPathWithInfo((_data, info) => {
    info.custom = 'from-asset-callback';
    return 'asset-with-info.js';
  });

  logger.clear();
  logger.info('loader context APIs are available');
  const secondLogger = this.getLogger('parallel-loader');
  logger.time('work');
  secondLogger.time('work');
  secondLogger.timeEnd('work');
  logger.timeEnd('work');
  logger.getChildLogger('child').info('child log');
  logger.getChildLogger('blocked').warn('blocked log');

  this.emitFile('loader-emitted.txt', 'hello-from-worker');
  this._module.emitFile(
    'module-emitted.txt',
    { source: () => 'hello-from-module-emit-file' },
    { immutable: true },
  );

  const resolveRequest = await new Promise((resolve, reject) => {
    this.resolve(this.context, './dependency.js', (err, _result, req) => {
      if (err) reject(err);
      else resolve(req);
    });
  });

  const missingResolveError = await new Promise((resolve) => {
    this.resolve(this.context, './does-not-exist', (err) => {
      resolve(err?.message ?? '');
    });
  });

  const getResolveRequest = await new Promise((resolve, reject) => {
    getResolve(this.context, './dependency.js', (err, _result, req) => {
      if (err) reject(err);
      else resolve(req);
    });
  });

  const customPromiseResult = await customResolve(this.context, '@dep');
  const fnPublicPathResult = await this.importModule('./resource.js?asset', {
    publicPath: () => '/worker-fn/',
  });

  return `module.exports = ${JSON.stringify({
    isMainThread,
    threadId,
    parallel: this.parallel,
    version: this.version,
    mode: this.mode,
    target: this.target,
    hasRootContext: Boolean(this.rootContext),
    hasHashFunction: Boolean(compilation.outputOptions.hashFunction),
    envConstType: typeof compilation.options.output.environment.const,
    compilationHashType: typeof compilation.hash,
    moduleType: this._module.type,
    moduleIdentifier: this._module.identifier().endsWith('resource.js'),
    moduleRequest: this._module.request.endsWith('resource.js'),
    moduleUserRequest: this._module.userRequest.endsWith('resource.js'),
    moduleRawRequest: this._module.rawRequest,
    logger: typeof logger.clear === 'function',
    resolve: resolveRequest?.path.endsWith('dependency.js'),
    resolveMissingRecorded:
      missingResolveError.length > 0 &&
      this.getMissingDependencies().some((dep) =>
        dep.includes('does-not-exist'),
      ),
    getResolve: getResolveRequest?.path.endsWith('dependency.js'),
    customResolvePromise: customPromiseResult.endsWith('dependency.js'),
    fnPublicPathResult,
    path,
    assetPath,
    pathWithInfo: pathWithInfo.path,
    pathWithInfoIdentity: pathWithInfo.info === callbackInfo,
    pathWithInfoCustom: pathWithInfo.info.custom,
    pathWithInfoFullhash:
      new Set(pathWithInfo.info.fullhash).size === 2 &&
      pathWithInfo.info.fullhash.includes('from-callback') &&
      pathWithInfo.info.fullhash.includes('info-hash'),
    assetPathWithInfo: assetPathWithInfo.path,
    assetPathWithInfoCustom: assetPathWithInfo.info.custom,
  })}`;
}
