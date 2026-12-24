import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { MessageChannel, type MessagePort } from 'node:worker_threads';
import type { JsLoaderState } from '@rspack/binding';
import { afterAll, beforeAll, describe, expect, it, rs } from 'rstack/test';

rs.mock('@rspack/binding', () => ({
  JsLoaderState: {
    Pitching: 'Pitching',
    Normal: 'Normal',
  },
}));

import {
  type HandleIncomingRequest,
  type LoaderNotificationMap,
  type LoaderRequestMap,
  type LoaderSyncRequestMap,
  RequestType,
  type WorkerArgs,
} from '../../src/loader-runner/parallel-v1/protocol';
import { attachLoaderTaskServer } from '../../src/loader-runner/parallel-v1/service';
import worker from '../../src/loader-runner/parallel-v1/worker';
import { WorkerRpcClient } from '../../src/util/worker/client';
import type { WorkerError } from '../../src/util/worker/types';

function createDeferred<T = void>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  const promise = new Promise<T>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

function createClient(port: MessagePort) {
  return new WorkerRpcClient<
    LoaderRequestMap,
    LoaderSyncRequestMap,
    LoaderNotificationMap
  >(port);
}

async function runWorkerLoaderTest(options: {
  loaderFileName: string;
  loaderCode: string;
  handleIncomingRequest: HandleIncomingRequest;
  loaderContextOverrides?: Record<string, any>;
  onPorts?: (ports: { mainPort: MessagePort; workerPort: MessagePort }) => void;
  verify: (promise: Promise<WorkerArgs>) => Promise<void>;
}) {
  const tempDir = await fs.mkdtemp(
    path.join(os.tmpdir(), 'rspack-worker-rpc-'),
  );
  const loaderPath = path.join(tempDir, options.loaderFileName);
  await fs.writeFile(loaderPath, options.loaderCode);

  const { port1: mainPort, port2: workerPort } = new MessageChannel();
  options.onPorts?.({ mainPort, workerPort });

  try {
    const { promise } = attachLoaderTaskServer(
      mainPort,
      options.handleIncomingRequest,
    );

    const entryPath = path.join(tempDir, 'entry.js');
    worker({
      args: ['input-code'],
      loaderState: 'Normal' as JsLoaderState,
      loaderContext: {
        version: 2,
        hot: false,
        context: tempDir,
        resourcePath: entryPath,
        resourceQuery: '',
        resourceFragment: '',
        resource: entryPath,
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
          identifier: entryPath,
          request: entryPath,
          userRequest: entryPath,
          rawRequest: './entry.js',
          buildInfo: {},
        },
        ...options.loaderContextOverrides,
      } as any,
      workerData: { workerPort },
    });

    await options.verify(promise);
  } finally {
    await fs.rm(tempDir, { recursive: true, force: true });
  }
}

describe('loader-runner WorkerRpcServer lifecycle', () => {
  beforeAll(() => {
    rs.stubGlobal('WEBPACK_VERSION', '5.0.0');
    rs.stubGlobal('RSPACK_VERSION', '0.0.0');
    rs.stubGlobal('IS_BROWSER', false);
  });

  afterAll(() => {
    rs.unstubAllGlobals();
  });
  it('preserves queued done completion when worker port closes with in-flight request', async () => {
    const { port1: mainPort, port2: workerPort } = new MessageChannel();
    const requestStarted = createDeferred();
    const requestDone = createDeferred();

    const { promise } = attachLoaderTaskServer(mainPort, (requestType) => {
      if (requestType === RequestType.EmitFile) {
        requestStarted.resolve();
        return requestDone.promise;
      }
      return undefined;
    });

    const client = createClient(workerPort);
    const emitPromise = client.send(RequestType.EmitFile, 'a.txt', 'hello');
    void emitPromise.catch(() => {});
    await requestStarted.promise;

    const closed = new Promise<void>((resolve) => {
      mainPort.once('close', resolve);
    });
    client.notify('done', 'loader-output');
    client.close();

    // Wait for mainPort's close event before releasing the in-flight request.
    await closed;
    requestDone.resolve();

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

    const client = createClient(workerPort);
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

    const client = createClient(workerPort);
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
    const unhandled: unknown[] = [];
    const onUnhandled = (reason: unknown) => {
      unhandled.push(reason);
    };
    process.on('unhandledRejection', onUnhandled);

    const loaderGate = createDeferred();
    (globalThis as any).__testLoaderGate = loaderGate.promise;

    try {
      await runWorkerLoaderTest({
        loaderFileName: 'failing-emit-loader.mjs',
        loaderCode: [
          'export default async function(source) {',
          '  this.emitFile("out.txt", "data");',
          '  await globalThis.__testLoaderGate;',
          '  return source;',
          '}',
        ].join('\n'),
        onPorts({ workerPort }) {
          workerPort.on('message', (msg) => {
            if (msg?.type === 'response-error') {
              // Yield one event-loop turn after the rejection reaches the worker so
              // an unhandledRejection would surface before the loader completes.
              setImmediate(() => loaderGate.resolve());
            }
          });
        },
        handleIncomingRequest(requestType) {
          if (requestType === RequestType.EmitFile) {
            throw new Error('emitFile boom');
          }
          return undefined;
        },
        async verify(promise) {
          await expect(promise).rejects.toThrow('emitFile boom');
          expect(unhandled).toEqual([]);
        },
      });
    } finally {
      delete (globalThis as any).__testLoaderGate;
      process.off('unhandledRejection', onUnhandled);
    }
  });

  it('settles an outstanding callback-style resolve after the loader task finishes', async () => {
    const resolveStarted = createDeferred();
    const resolveReply = createDeferred<[string, undefined]>();

    try {
      await runWorkerLoaderTest({
        loaderFileName: 'dangling-resolve-loader.mjs',
        loaderCode: [
          'export default function(source) {',
          '  globalThis.__testResolveSettled = new Promise((resolve) => {',
          '    this.resolve(this.context, "./dep.js", (err, result) => {',
          '      resolve({ err: err?.message ?? null, result });',
          '    });',
          '  });',
          '  return source;',
          '}',
        ].join('\n'),
        handleIncomingRequest(requestType) {
          if (requestType === RequestType.Resolve) {
            resolveStarted.resolve();
            return resolveReply.promise;
          }
          return undefined;
        },
        async verify(promise) {
          await resolveStarted.promise;
          resolveReply.resolve(['/resolved/dep.js', undefined]);

          await expect(promise).resolves.toEqual(['input-code']);
          await expect(
            (globalThis as any).__testResolveSettled,
          ).resolves.toEqual({
            err: null,
            result: '/resolved/dep.js',
          });
        },
      });
    } finally {
      delete (globalThis as any).__testResolveSettled;
    }
  });

  it('drains a second emitFile queued during pendingRequests drain and reports its failure', async () => {
    const firstEmitDone = createDeferred();
    const secondEmitStarted = createDeferred();

    await runWorkerLoaderTest({
      loaderFileName: 'nested-emit-loader.mjs',
      loaderCode: [
        'export default function(source) {',
        '  this.resolve(this.context, "./dep.js", () => {',
        '    this.emitFile("second.txt", "second");',
        '  });',
        '  this.emitFile("first.txt", "first");',
        '  return source;',
        '}',
      ].join('\n'),
      handleIncomingRequest(requestType, ...args) {
        if (requestType === RequestType.Resolve) {
          return ['/resolved/dep.js', undefined];
        }
        if (requestType === RequestType.EmitFile) {
          if (args[0] === 'first.txt') {
            return firstEmitDone.promise;
          }
          if (args[0] === 'second.txt') {
            secondEmitStarted.resolve();
            throw new Error('second emitFile failed');
          }
        }
        return undefined;
      },
      async verify(promise) {
        await secondEmitStarted.promise;
        firstEmitDone.resolve();
        await expect(promise).rejects.toThrow('second emitFile failed');
      },
    });
  });

  it('preserves serialized compiler and compilation fields and dynamic hash lookup', async () => {
    await runWorkerLoaderTest({
      loaderFileName: 'shim-fields-loader.mjs',
      loaderContextOverrides: {
        _compiler: {
          options: {
            mode: 'production',
            experiments: { css: true, customExp: 'kept' },
          },
          customField: 42,
        },
        _compilation: {
          hash: 'abc123',
          options: {
            output: {
              environment: { arrowFunction: false },
              publicPath: '/static/',
            },
          },
          outputOptions: {
            environment: { arrowFunction: true },
            hashFunction: 'xxhash64',
          },
          customCompilationField: 'ok',
        },
      },
      loaderCode: [
        'export default function() {',
        '  const before = this.utils.createHash().update("a").digest("hex").length;',
        '  this._compilation.outputOptions = {',
        '    ...this._compilation.outputOptions,',
        '    hashFunction: "sha256",',
        '  };',
        '  const after = this.utils.createHash().update("a").digest("hex").length;',
        '  return JSON.stringify({',
        '    mode: this._compiler.options.mode,',
        '    css: this._compiler.options.experiments.css,',
        '    customExp: this._compiler.options.experiments.customExp,',
        '    customField: this._compiler.customField,',
        '    hash: this._compilation.hash,',
        '    environment: this._compilation.options.output.environment,',
        '    outputEnvironment: this._compilation.outputOptions.environment,',
        '    publicPath: this._compilation.options.output.publicPath,',
        '    customCompilationField: this._compilation.customCompilationField,',
        '    before,',
        '    after,',
        '  });',
        '}',
      ].join('\n'),
      handleIncomingRequest: () => undefined,
      async verify(promise) {
        await expect(promise).resolves.toEqual([
          JSON.stringify({
            mode: 'production',
            css: true,
            customExp: 'kept',
            customField: 42,
            hash: 'abc123',
            environment: { arrowFunction: false },
            outputEnvironment: { arrowFunction: true },
            publicPath: '/static/',
            customCompilationField: 'ok',
            before: 16,
            after: 64,
          }),
        ]);
      },
    });
  });

  it('reports done-error when flushing an uncloneable log entry fails', async () => {
    const unhandled: unknown[] = [];
    const onUnhandled = (reason: unknown) => {
      unhandled.push(reason);
    };
    process.on('unhandledRejection', onUnhandled);

    try {
      await runWorkerLoaderTest({
        loaderFileName: 'uncloneable-log-loader.mjs',
        loaderCode: [
          'export default function(source) {',
          '  this.getLogger("test").log(() => {});',
          '  return source;',
          '}',
        ].join('\n'),
        handleIncomingRequest: () => undefined,
        async verify(promise) {
          await expect(promise).rejects.toThrow(/could not be cloned/i);
          expect(unhandled).toEqual([]);
        },
      });
    } finally {
      process.off('unhandledRejection', onUnhandled);
    }
  });
});
