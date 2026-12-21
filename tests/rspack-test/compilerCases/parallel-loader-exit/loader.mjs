import { isMainThread, threadId } from 'node:worker_threads';

/** @type {import('@rspack/core').LoaderDefinition} */
export default function () {
  this.cacheable(false);
  const path = this._compilation.getPath('[name].js', {
    chunk: { name: 'main' },
  });
  this.experiments.emitDiagnostic({
    severity: 'warning',
    message: 'parallel loader exit check',
  });
  this.getLogger('parallel-loader-exit').info('worker log');
  this.emitFile(
    'result.json',
    JSON.stringify({ isMainThread, threadId, path }),
  );
  return 'export default "ok";\n';
}
