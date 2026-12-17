import path from 'node:path';
import querystring from 'node:querystring';
import { promisify } from 'node:util';
import binding from '@rspack/binding';
import type {
  LoaderContext,
  LoaderContextCallback,
} from '../config/adapterRuleUse';
import type { Compiler } from '../exports';
import loadLoaderRaw from './loadLoader';
import type { LoaderObject } from './shared';

export function stringifyLoaderRequest(
  loaderPath: string,
  query: string,
  fragment: string,
  hashEscape = '\u200b#',
): string {
  const request = loaderPath + query;
  return (
    (request.includes('#') ? request.replace(/#/g, hashEscape) : request) +
    fragment
  );
}

export function dirname(filePath: string): string {
  if (filePath === '/') return '/';
  const i = filePath.lastIndexOf('/');
  const j = filePath.lastIndexOf('\\');
  const i2 = filePath.indexOf('/');
  const j2 = filePath.indexOf('\\');
  const idx = i > j ? i : j;
  const idx2 = i > j ? i2 : j2;
  if (idx < 0) return filePath;
  if (idx === idx2) return filePath.slice(0, idx + 1);
  return filePath.slice(0, idx);
}

export function getCurrentLoader(
  loaderContext: LoaderContext,
  index = loaderContext.loaderIndex,
) {
  if (
    loaderContext.loaders?.length &&
    index < loaderContext.loaders.length &&
    index >= 0 &&
    loaderContext.loaders[index]
  ) {
    return loaderContext.loaders[index];
  }
  return null;
}

export function getLoaderOptions(loaderContext: LoaderContext) {
  const loader = getCurrentLoader(loaderContext);
  let options = loader?.options;

  if (typeof options === 'string') {
    if (options.startsWith('{') && options.endsWith('}')) {
      try {
        options = JSON.parse(options);
      } catch (e: any) {
        throw new Error(
          `JSON parsing failed for loader's string options: ${e.message}`,
        );
      }
    } else {
      options = querystring.parse(options);
    }
  }

  if (options === null || options === undefined) {
    options = {};
  }

  return options;
}

const decoder = new TextDecoder();

function utf8BufferToString(buf: Uint8Array) {
  // The provided ArrayBufferView value must not be shared.
  // ArrayBuffer or Uint8Array objects from other contexts (i.e. iframes) do not pass
  // the `instanceof` check but they should be treated as of that type.
  const isShared =
    buf.buffer instanceof SharedArrayBuffer ||
    buf.buffer.constructor?.name === 'SharedArrayBuffer';

  const str = decoder.decode(isShared ? Buffer.from(buf) : buf);
  if (str.charCodeAt(0) === 0xfeff) {
    return str.slice(1);
  }
  return str;
}

export function convertArgs(args: any[], raw: boolean) {
  if (!raw && args[0] instanceof Uint8Array)
    args[0] = utf8BufferToString(args[0]);
  else if (raw && typeof args[0] === 'string')
    args[0] = Buffer.from(args[0], 'utf-8');

  // Ensure `Buffer` is used instead of `Uint8Array`
  if (raw && args[0] instanceof Uint8Array && !Buffer.isBuffer(args[0])) {
    args[0] = Buffer.from(
      args[0].buffer,
      args[0].byteOffset,
      args[0].byteLength,
    );
  }
}

export const loadLoader: (
  loaderObject: LoaderObject,
  compiler: Compiler | undefined,
) => Promise<void> = promisify(loadLoaderRaw);

function LOADER_EXECUTION(
  fn: Function,
  context: LoaderContext,
  args: unknown[],
) {
  return fn.apply(context, args);
}

export const runSyncOrAsync = promisify(function runSyncOrAsync(
  fn: Function,
  context: LoaderContext,
  args: any[],
  callback: (err: Error | null | undefined, args: any[]) => void,
) {
  let isSync = true;
  let isDone = false;
  let isError = false; // internal error
  let reportedError = false;
  context.async = function async() {
    if (isDone) {
      if (reportedError) return undefined as any; // ignore
      throw new Error('async(): The callback was already called.');
    }
    isSync = false;
    return innerCallback;
  };
  const innerCallback: LoaderContextCallback = (err, ...args) => {
    if (isDone) {
      if (reportedError) return; // ignore
      throw new Error('callback(): The callback was already called.');
    }
    isDone = true;
    isSync = false;
    try {
      callback(err, args);
    } catch (e) {
      isError = true;
      throw e;
    }
  };
  context.callback = innerCallback;

  try {
    // Keep this frame so error details can exclude loader-runner internals.
    const result = /*#__NOINLINE__*/ LOADER_EXECUTION(fn, context, args);
    if (isSync) {
      isDone = true;
      if (result === undefined) {
        callback(null, []);
        return;
      }
      if (
        result &&
        typeof result === 'object' &&
        typeof result.then === 'function'
      ) {
        result.then((r: unknown) => {
          callback(null, [r]);
        }, callback);
        return;
      }
      callback(null, [result]);
      return;
    }
  } catch (e: unknown) {
    // use string for napi getter
    const err = e as Error;
    if ('hideStack' in err && err.hideStack) {
      err.hideStack = 'true';
    }
    if (isError) throw e;
    if (isDone) {
      // loader is already "done", so we cannot use the callback function
      // for better debugging we print the error on the console
      if (e instanceof Error) console.error(e.stack);
      else console.error(e);
      return;
    }
    isDone = true;
    reportedError = true;
    callback(e as Error, []);
  }
});
// from rsdoctor https://github.com/web-infra-dev/rsdoctor/blob/02e6cc484320083712ad922c4fff5ed41e960e25/packages/core/src/build-utils/build/utils/loader.ts#L56
// extract human readable loader name from loader path
export function extractLoaderName(loaderPath: string, cwd = ''): string {
  let res = loaderPath.replace(cwd, '');

  if (!path.isAbsolute(res)) return res;

  const nms = '/node_modules/';
  const idx = res.lastIndexOf(nms);

  if (idx !== -1) {
    // babel-loader/lib/index.js
    res = res.slice(idx + nms.length);

    const ln = 'loader';
    const lnIdx = res.lastIndexOf(ln);
    if (lnIdx > -1) {
      // babel-loader
      res = res.slice(0, lnIdx + ln.length);
    }
  }

  return res;
}

const WASI_DISPOSE_SYMBOL = Symbol.for('napi.rs.wasi.dispose');

export function isWasmBinding(): boolean {
  return (
    !IS_BROWSER &&
    (Boolean(process.env.WASM) ||
      Boolean(binding && WASI_DISPOSE_SYMBOL in binding))
  );
}

const UNCLONEABLE_PATH_DEPTH = 6;

function findUncloneablePath(
  value: unknown,
  propPath: string,
  depth: number,
): { path: string; reason: string } | undefined {
  try {
    structuredClone(value);
    return undefined;
  } catch (e: any) {
    if (depth > 0 && typeof value === 'object' && value !== null) {
      for (const key of Object.keys(value)) {
        const deeper = findUncloneablePath(
          (value as Record<string, unknown>)[key],
          `${propPath}.${key}`,
          depth - 1,
        );
        if (deeper) {
          return deeper;
        }
      }
    }
    return { path: propPath, reason: e.message };
  }
}

export function checkCloneableProps(
  task: Record<string, unknown>,
  loaderRequest: string,
  formatPath: (propPath: string) => string = (propPath) => propPath,
): void {
  const found: { path: string; reason: string }[] = [];

  for (const key of Object.keys(task)) {
    const uncloneable = findUncloneablePath(
      task[key],
      key,
      UNCLONEABLE_PATH_DEPTH,
    );
    if (uncloneable) {
      found.push(uncloneable);
    }
  }

  if (found.length > 0) {
    const loaderName = loaderRequest
      ? extractLoaderName(loaderRequest)
      : 'Parallel loader';
    const details = found
      .map((item) => `  ${formatPath(item.path)}: ${item.reason}`)
      .join('\n');

    throw new Error(
      `${loaderName} cannot run with \`parallel: true\`. A parallel loader runs in a worker thread and receives its loader context through a structured clone, so the loader options and the custom \`module.buildInfo\` fields the module already carries all have to be cloneable:\n${details}\nEither remove \`parallel\` from this loader, or keep the value above out of the loader options and \`module.buildInfo\`.`,
    );
  }
}
