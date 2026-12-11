import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { MessageChannel } from 'node:worker_threads';
import type { JsLoaderState } from '@rspack/binding';
import { describe, expect, it, rs } from 'rstack/test';

rs.mock('@rspack/binding', () => ({
  JsLoaderState: {
    Pitching: 'Pitching',
    Normal: 'Normal',
  },
}));
import {
  type LoaderNotificationMap,
  type LoaderRequestMap,
  type LoaderSyncRequestMap,
  RequestType,
} from '../../src/loader-runner/protocol';
import { attachLoaderTaskServer } from '../../src/loader-runner/service';
import worker from '../../src/loader-runner/worker';
import { WorkerRpcClient } from '../../src/util/worker/client';
import type { WorkerError } from '../../src/util/worker/types';

describe('loader-runner WorkerRpcServer lifecycle', () => {
  it('preserves queued done completion when worker port closes with in-flight request', async () => {
    const { port1: mainPort, port2: workerPort } = new MessageChannel();
    let releaseRequest!: () => void;
    let requestStarted!: () => void;
    const started = new Promise<void>((resolve) => {
      requestStarted = resolve;
    });

    const { promise } = attachLoaderTaskServer(mainPort, (requestType) => {
      if (requestType === RequestType.EmitFile) {
        requestStarted();
        return new Promise<void>((resolve) => {
          releaseRequest = resolve;
        });
      }
      return undefined;
    });

    const client = new WorkerRpcClient<
      LoaderRequestMap,
      LoaderSyncRequestMap,
      LoaderNotificationMap
    >(workerPort);

    const emitPromise = client.send(RequestType.EmitFile, 'a.txt', 'hello');
    void emitPromise.catch(() => {});
    await started;

    const closed = new Promise<void>((resolve) => {
      mainPort.once('close', resolve);
    });
    client.notify('done', 'loader-output');
    client.close();

    // Wait for mainPort's close event before releasing the in-flight request.
    await closed;
    releaseRequest();

    await expect(promise).resolves.toEqual(['loader-output']);
  });

  it('rejects when worker port closes before sending completion', async () => {
    const { port1: mainPort, port2: workerPort } = new MessageChannel();
    const { promise } = attachLoaderTaskServer(mainPort, () => undefined);

    workerPort.close();

    await expect(promise).rejects.toThrow('Loader worker RPC channel closed');
  });

  it('rejects with notification error instead of accepting queued done', async () => {
    const { port1: mainPort, port2: workerPort } = new MessageChannel();
    const seen: string[] = [];

    const { promise } = attachLoaderTaskServer(
      mainPort,
      (requestType, ...args) => {
        if (requestType === RequestType.AddDependency) {
          seen.push(args[0]);
          if (args[0] === 'bad') {
            throw new Error('notification failed');
          }
        }
        return undefined;
      },
    );

    const client = new WorkerRpcClient<
      LoaderRequestMap,
      LoaderSyncRequestMap,
      LoaderNotificationMap
    >(workerPort);

    try {
      client.notify(RequestType.AddDependency, 'bad');
      client.notify(RequestType.AddDependency, 'good');
      client.notify('done', 'should-not-resolve');

      await expect(promise).rejects.toThrow('notification failed');
      expect(seen).toEqual(['bad', 'good']);
    } finally {
      client.close();
    }
  });

  it('rejects instead of hanging when deserializeError throws on done-error', async () => {
    const { port1: mainPort, port2: workerPort } = new MessageChannel();
    const { promise } = attachLoaderTaskServer(mainPort, () => undefined);

    const client = new WorkerRpcClient<
      LoaderRequestMap,
      LoaderSyncRequestMap,
      LoaderNotificationMap
    >(workerPort);

    try {
      const unstringifiableError = {
        message: { toString: null, valueOf: null },
      } as unknown as WorkerError;
      client.notify('done-error', unstringifiableError);

      await expect(promise).rejects.toThrow(TypeError);
    } finally {
      client.close();
    }
  });

  it('reports emitFile failure via done-error without unhandledRejection while async loader awaits other work', async () => {
    const tempDir = await fs.mkdtemp(
      path.join(os.tmpdir(), 'rspack-worker-rpc-'),
    );
    const loaderPath = path.join(tempDir, 'failing-emit-loader.mjs');
    await fs.writeFile(
      loaderPath,
      [
        'export default async function(source) {',
        '  this.emitFile("out.txt", "data");',
        '  await globalThis.__testLoaderGate;',
        '  return source;',
        '}',
      ].join('\n'),
    );

    const unhandled: unknown[] = [];
    const onUnhandled = (reason: unknown) => {
      unhandled.push(reason);
    };
    process.on('unhandledRejection', onUnhandled);

    const prevWebpackVersion = (globalThis as any).WEBPACK_VERSION;
    const prevRspackVersion = (globalThis as any).RSPACK_VERSION;
    const prevIsBrowser = (globalThis as any).IS_BROWSER;
    (globalThis as any).WEBPACK_VERSION = '5.0.0';
    (globalThis as any).RSPACK_VERSION = '0.0.0';
    (globalThis as any).IS_BROWSER = false;

    let releaseLoader!: () => void;
    (globalThis as any).__testLoaderGate = new Promise<void>((resolve) => {
      releaseLoader = resolve;
    });

    const { port1: mainPort, port2: workerPort } = new MessageChannel();
    workerPort.on('message', (msg) => {
      if (msg?.type === 'response-error') {
        // Yield one event-loop turn after the rejection reaches the worker so
        // an unhandledRejection would surface before the loader completes.
        setImmediate(releaseLoader);
      }
    });
    try {
      const { promise } = attachLoaderTaskServer(mainPort, (requestType) => {
        if (requestType === RequestType.EmitFile) {
          throw new Error('emitFile boom');
        }
        return undefined;
      });

      worker({
        args: ['input-code'],
        loaderState: 'Normal' as JsLoaderState,
        loaderContext: {
          version: 2,
          hot: false,
          context: tempDir,
          resourcePath: path.join(tempDir, 'entry.js'),
          resourceQuery: '',
          resourceFragment: '',
          resource: path.join(tempDir, 'entry.js'),
          mode: 'development',
          sourceMap: false,
          rootContext: tempDir,
          loaderIndex: 0,
          loaderChainStart: 0,
          loaderChainEnd: 1,
          loaders: [
            {
              request: loaderPath,
              path: loaderPath,
              query: '',
              fragment: '',
              type: '',
              options: {},
              ident: '',
              data: null,
              normalExecuted: false,
              pitchExecuted: true,
              filterMatched: false,
              parallel: true,
            },
          ],
          _compiler: { options: {} },
          _compilation: {
            hash: null,
            options: { output: { environment: {} } },
            outputOptions: { hashFunction: 'xxhash64' },
          },
          _module: {
            type: 'javascript/auto',
            identifier: path.join(tempDir, 'entry.js'),
            request: path.join(tempDir, 'entry.js'),
            userRequest: path.join(tempDir, 'entry.js'),
            rawRequest: './entry.js',
            buildInfo: {},
          },
        } as any,
        workerData: { workerPort },
      });

      await expect(promise).rejects.toThrow('emitFile boom');
      expect(unhandled).toEqual([]);
    } finally {
      delete (globalThis as any).__testLoaderGate;
      if (prevWebpackVersion === undefined) {
        delete (globalThis as any).WEBPACK_VERSION;
      } else {
        (globalThis as any).WEBPACK_VERSION = prevWebpackVersion;
      }
      if (prevRspackVersion === undefined) {
        delete (globalThis as any).RSPACK_VERSION;
      } else {
        (globalThis as any).RSPACK_VERSION = prevRspackVersion;
      }
      if (prevIsBrowser === undefined) {
        delete (globalThis as any).IS_BROWSER;
      } else {
        (globalThis as any).IS_BROWSER = prevIsBrowser;
      }
      process.off('unhandledRejection', onUnhandled);
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  it('settles an outstanding callback-style resolve after the loader task finishes', async () => {
    const tempDir = await fs.mkdtemp(
      path.join(os.tmpdir(), 'rspack-worker-rpc-'),
    );
    const loaderPath = path.join(tempDir, 'dangling-resolve-loader.mjs');
    await fs.writeFile(
      loaderPath,
      [
        'export default function(source) {',
        '  globalThis.__testResolveSettled = new Promise((resolve) => {',
        '    this.resolve(this.context, "./dep.js", (err, result) => {',
        '      resolve({ err: err?.message ?? null, result });',
        '    });',
        '  });',
        '  return source;',
        '}',
      ].join('\n'),
    );

    const prevWebpackVersion = (globalThis as any).WEBPACK_VERSION;
    const prevRspackVersion = (globalThis as any).RSPACK_VERSION;
    const prevIsBrowser = (globalThis as any).IS_BROWSER;
    (globalThis as any).WEBPACK_VERSION = '5.0.0';
    (globalThis as any).RSPACK_VERSION = '0.0.0';
    (globalThis as any).IS_BROWSER = false;

    let releaseResolve!: (value: [string, undefined]) => void;
    let resolveArrived!: () => void;
    const resolveStarted = new Promise<void>((resolve) => {
      resolveArrived = resolve;
    });
    const { port1: mainPort, port2: workerPort } = new MessageChannel();
    try {
      const { promise } = attachLoaderTaskServer(mainPort, (requestType) => {
        if (requestType === RequestType.Resolve) {
          resolveArrived();
          return new Promise<[string, undefined]>((resolve) => {
            releaseResolve = resolve;
          });
        }
        return undefined;
      });

      worker({
        args: ['input-code'],
        loaderState: 'Normal' as JsLoaderState,
        loaderContext: {
          version: 2,
          hot: false,
          context: tempDir,
          resourcePath: path.join(tempDir, 'entry.js'),
          resourceQuery: '',
          resourceFragment: '',
          resource: path.join(tempDir, 'entry.js'),
          mode: 'development',
          sourceMap: false,
          rootContext: tempDir,
          loaderIndex: 0,
          loaderChainStart: 0,
          loaderChainEnd: 1,
          loaders: [
            {
              request: loaderPath,
              path: loaderPath,
              query: '',
              fragment: '',
              type: '',
              options: {},
              ident: '',
              data: null,
              normalExecuted: false,
              pitchExecuted: true,
              filterMatched: false,
              parallel: true,
            },
          ],
          _compiler: { options: {} },
          _compilation: {
            hash: null,
            options: { output: { environment: {} } },
            outputOptions: { hashFunction: 'xxhash64' },
          },
          _module: {
            type: 'javascript/auto',
            identifier: path.join(tempDir, 'entry.js'),
            request: path.join(tempDir, 'entry.js'),
            userRequest: path.join(tempDir, 'entry.js'),
            rawRequest: './entry.js',
            buildInfo: {},
          },
        } as any,
        workerData: { workerPort },
      });

      // Wait until the Resolve request arrives on the server before replying.
      await resolveStarted;
      releaseResolve(['/resolved/dep.js', undefined]);

      await expect(promise).resolves.toEqual(['input-code']);
      await expect((globalThis as any).__testResolveSettled).resolves.toEqual({
        err: null,
        result: '/resolved/dep.js',
      });
    } finally {
      delete (globalThis as any).__testResolveSettled;
      if (prevWebpackVersion === undefined) {
        delete (globalThis as any).WEBPACK_VERSION;
      } else {
        (globalThis as any).WEBPACK_VERSION = prevWebpackVersion;
      }
      if (prevRspackVersion === undefined) {
        delete (globalThis as any).RSPACK_VERSION;
      } else {
        (globalThis as any).RSPACK_VERSION = prevRspackVersion;
      }
      if (prevIsBrowser === undefined) {
        delete (globalThis as any).IS_BROWSER;
      } else {
        (globalThis as any).IS_BROWSER = prevIsBrowser;
      }
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  it('drains a second emitFile queued during pendingRequests drain and reports its failure', async () => {
    const tempDir = await fs.mkdtemp(
      path.join(os.tmpdir(), 'rspack-worker-rpc-'),
    );
    const loaderPath = path.join(tempDir, 'nested-emit-loader.mjs');
    await fs.writeFile(
      loaderPath,
      [
        'export default function(source) {',
        '  this.resolve(this.context, "./dep.js", () => {',
        '    this.emitFile("second.txt", "second");',
        '  });',
        '  this.emitFile("first.txt", "first");',
        '  return source;',
        '}',
      ].join('\n'),
    );

    const prevWebpackVersion = (globalThis as any).WEBPACK_VERSION;
    const prevRspackVersion = (globalThis as any).RSPACK_VERSION;
    const prevIsBrowser = (globalThis as any).IS_BROWSER;
    (globalThis as any).WEBPACK_VERSION = '5.0.0';
    (globalThis as any).RSPACK_VERSION = '0.0.0';
    (globalThis as any).IS_BROWSER = false;

    let releaseFirstEmit!: () => void;
    let secondEmitArrived!: () => void;
    const secondEmitStarted = new Promise<void>((resolve) => {
      secondEmitArrived = resolve;
    });

    const { port1: mainPort, port2: workerPort } = new MessageChannel();
    try {
      const { promise } = attachLoaderTaskServer(
        mainPort,
        (requestType, ...args) => {
          if (requestType === RequestType.Resolve) {
            return ['/resolved/dep.js', undefined];
          }
          if (requestType === RequestType.EmitFile) {
            if (args[0] === 'first.txt') {
              return new Promise<void>((resolve) => {
                releaseFirstEmit = resolve;
              });
            }
            if (args[0] === 'second.txt') {
              secondEmitArrived();
              throw new Error('second emitFile failed');
            }
          }
          return undefined;
        },
      );

      worker({
        args: ['input-code'],
        loaderState: 'Normal' as JsLoaderState,
        loaderContext: {
          version: 2,
          hot: false,
          context: tempDir,
          resourcePath: path.join(tempDir, 'entry.js'),
          resourceQuery: '',
          resourceFragment: '',
          resource: path.join(tempDir, 'entry.js'),
          mode: 'development',
          sourceMap: false,
          rootContext: tempDir,
          loaderIndex: 0,
          loaderChainStart: 0,
          loaderChainEnd: 1,
          loaders: [
            {
              request: loaderPath,
              path: loaderPath,
              query: '',
              fragment: '',
              type: '',
              options: {},
              ident: '',
              data: null,
              normalExecuted: false,
              pitchExecuted: true,
              filterMatched: false,
              parallel: true,
            },
          ],
          _compiler: { options: {} },
          _compilation: {
            hash: null,
            options: { output: { environment: {} } },
            outputOptions: { hashFunction: 'xxhash64' },
          },
          _module: {
            type: 'javascript/auto',
            identifier: path.join(tempDir, 'entry.js'),
            request: path.join(tempDir, 'entry.js'),
            userRequest: path.join(tempDir, 'entry.js'),
            rawRequest: './entry.js',
            buildInfo: {},
          },
        } as any,
        workerData: { workerPort },
      });

      await secondEmitStarted;
      releaseFirstEmit();
      await expect(promise).rejects.toThrow('second emitFile failed');
    } finally {
      if (prevWebpackVersion === undefined) {
        delete (globalThis as any).WEBPACK_VERSION;
      } else {
        (globalThis as any).WEBPACK_VERSION = prevWebpackVersion;
      }
      if (prevRspackVersion === undefined) {
        delete (globalThis as any).RSPACK_VERSION;
      } else {
        (globalThis as any).RSPACK_VERSION = prevRspackVersion;
      }
      if (prevIsBrowser === undefined) {
        delete (globalThis as any).IS_BROWSER;
      } else {
        (globalThis as any).IS_BROWSER = prevIsBrowser;
      }
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });
});
