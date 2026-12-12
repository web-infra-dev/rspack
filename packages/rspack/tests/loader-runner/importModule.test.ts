import type {
  JsExecuteModuleResult,
  JsLoaderDependencies,
  JsLoaderRunEffects,
  JsLoaderRunState,
} from '@rspack/binding';
import { describe, expect, it } from 'rstack/test';
import type { LoaderContext } from '../../src/config/adapterRuleUse';
import {
  initCommonLoaderContext,
  type NativeImportModuleFn,
} from '../../src/loader-runner/shared';

function emptyDependencies(): JsLoaderDependencies {
  return {
    fileDependencies: [],
    contextDependencies: [],
    missingDependencies: [],
    buildDependencies: [],
  };
}

function createImportModuleContext({
  executionResult,
  executionError,
  errors = [],
  importModuleNative,
  takeModuleExecutionResult,
  onImportTraceStart,
  onImportTraceEnd,
}: {
  executionResult?: unknown;
  executionError?: unknown;
  errors?: JsExecuteModuleResult['errors'];
  importModuleNative?: NativeImportModuleFn;
  takeModuleExecutionResult?: (
    id: number,
    callback: (err: unknown, exports?: unknown) => void,
  ) => void;
  onImportTraceStart?: () => void;
  onImportTraceEnd?: () => void;
}) {
  const loaderContext = {} as LoaderContext;
  const results = new Map<
    number,
    { ok: true; exports: unknown } | { ok: false; error: unknown }
  >([
    [
      1,
      executionError !== undefined
        ? { ok: false, error: executionError }
        : { ok: true, exports: executionResult },
    ],
  ]);
  const state = {
    loaderIndex: 0,
    cacheable: true,
    content: null,
    dependencies: emptyDependencies(),
    addedDependencies: emptyDependencies(),
    removedDependencies: emptyDependencies(),
    items: [],
  } as unknown as JsLoaderRunState;
  const effects: JsLoaderRunEffects = {};

  initCommonLoaderContext(loaderContext, loaderContext, {
    resource: '/project/src/entry.js',
    hot: false,
    mode: 'development',
    sourceMap: false,
    rootContext: '/project',
    loaders: [],
    state,
    effects,
    getResolver: () => {
      throw new Error('unexpected resolver call');
    },
    importModuleNative:
      importModuleNative ??
      ((_request, _layer, _publicPath, _baseUri, _orig, _ctx, cb) => {
        queueMicrotask(() => {
          cb(null, {
            id: 1,
            cacheable: true,
            fileDependencies: [],
            contextDependencies: [],
            buildDependencies: [],
            missingDependencies: [],
            errors,
          });
        });
      }),
    takeModuleExecutionResult:
      takeModuleExecutionResult ??
      ((id, cb) => {
        const res = results.get(id);
        results.delete(id);
        if (res && !res.ok && res.error != null) {
          cb(res.error);
        } else {
          cb(null, res?.ok ? res.exports : undefined);
        }
      }),
    getModuleIdentifier: () => '/project/src/entry.js',
    onImportTraceStart,
    onImportTraceEnd,
  });

  return loaderContext;
}

describe('initCommonLoaderContext importModule', () => {
  it('passes an exported resolved Promise directly to callback without unwrapping', async () => {
    const exportedPromise = Promise.resolve('settled');
    const loaderContext = createImportModuleContext({
      executionResult: exportedPromise,
    });

    const result = await new Promise<{ err: unknown; exports: unknown }>(
      (resolve) => {
        loaderContext.importModule('./settled.js', {}, (err, exports) => {
          resolve({ err, exports });
        });
      },
    );

    expect(result.err).toBeUndefined();
    expect(result.exports).toBe(exportedPromise);
    expect(await result.exports).toBe('settled');
  });

  it('unwraps an exported Promise when called without a callback', async () => {
    const loaderContext = createImportModuleContext({
      executionResult: Promise.resolve('settled'),
    });

    const result = await loaderContext.importModule('./settled.js', {});
    expect(result).toBe('settled');
  });

  it('does not hang callback when module exports a never-settling Promise', async () => {
    const pendingPromise = new Promise(() => {});
    const loaderContext = createImportModuleContext({
      executionResult: pendingPromise,
    });

    const result = await Promise.race([
      new Promise<{ status: 'ok'; err: unknown; exports: unknown }>(
        (resolve) => {
          loaderContext.importModule('./pending.js', {}, (err, exports) => {
            resolve({ status: 'ok', err, exports });
          });
        },
      ),
      new Promise<{ status: 'timeout' }>((resolve) => {
        setTimeout(() => resolve({ status: 'timeout' }), 100);
      }),
    ]);

    expect(result).toEqual({
      status: 'ok',
      err: undefined,
      exports: pendingPromise,
    });
  });

  it('passes an exported rejected Promise to callback as exports rather than error', async () => {
    const rejectedPromise = Promise.reject(new Error('exported-rejection'));
    rejectedPromise.catch(() => {});
    const loaderContext = createImportModuleContext({
      executionResult: rejectedPromise,
    });

    const result = await new Promise<{ err: unknown; exports: unknown }>(
      (resolve) => {
        loaderContext.importModule('./rejected.js', {}, (err, exports) => {
          resolve({ err, exports });
        });
      },
    );

    expect(result.err).toBeUndefined();
    expect(result.exports).toBe(rejectedPromise);
  });

  it('does not invoke then() on an exported thenable in callback form', async () => {
    let thenCalled = false;
    const thenable = {
      then(resolve: (value: string) => void) {
        thenCalled = true;
        resolve('unwrapped');
      },
    };
    const loaderContext = createImportModuleContext({
      executionResult: thenable,
    });

    const result = await new Promise<{ err: unknown; exports: unknown }>(
      (resolve) => {
        loaderContext.importModule('./thenable.js', {}, (err, exports) => {
          resolve({ err, exports });
        });
      },
    );

    expect(result.err).toBeUndefined();
    expect(result.exports).toBe(thenable);
    expect(thenCalled).toBe(false);
  });

  it('forwards a thrown Promise in execution errors without awaiting it', async () => {
    const thrownPromise = new Promise(() => {});
    const loaderContext = createImportModuleContext({
      executionError: thrownPromise,
      errors: [new Error('fallback-error') as any],
    });

    const result = await Promise.race([
      new Promise<{ status: 'ok'; err: unknown; exports: unknown }>(
        (resolve) => {
          loaderContext.importModule('./throws.js', {}, (err, exports) => {
            resolve({ status: 'ok', err, exports });
          });
        },
      ),
      new Promise<{ status: 'timeout' }>((resolve) => {
        setTimeout(() => resolve({ status: 'timeout' }), 100);
      }),
    ]);

    expect(result).toEqual({
      status: 'ok',
      err: thrownPromise,
      exports: undefined,
    });
  });

  it('ends import trace once even when callback throws synchronously', () => {
    let traceStarts = 0;
    let traceEnds = 0;
    const loaderContext = createImportModuleContext({
      executionResult: 'ok',
      importModuleNative: (
        _request,
        _layer,
        _publicPath,
        _baseUri,
        _orig,
        _ctx,
        cb,
      ) => {
        cb(null, {
          id: 1,
          cacheable: true,
          fileDependencies: [],
          contextDependencies: [],
          buildDependencies: [],
          missingDependencies: [],
          errors: [],
        });
      },
      onImportTraceStart: () => {
        traceStarts += 1;
      },
      onImportTraceEnd: () => {
        traceEnds += 1;
      },
    });

    expect(() => {
      loaderContext.importModule('./sync.js', {}, () => {
        throw new Error('callback-boom');
      });
    }).toThrow('callback-boom');
    expect(traceStarts).toBe(1);
    expect(traceEnds).toBe(1);
  });

  it('supports asynchronous takeModuleExecutionResult delivery and error forwarding', async () => {
    const okContext = createImportModuleContext({
      takeModuleExecutionResult: (_id, cb) => {
        queueMicrotask(() => cb(null, { answer: 42 }));
      },
    });
    expect(await okContext.importModule('./async.js', {})).toEqual({
      answer: 42,
    });

    const errContext = createImportModuleContext({
      errors: [new Error('fallback') as any],
      takeModuleExecutionResult: (_id, cb) => {
        queueMicrotask(() => cb(new Error('rpc-failed')));
      },
    });
    await expect(errContext.importModule('./async-err.js', {})).rejects.toThrow(
      'rpc-failed',
    );
  });
});
