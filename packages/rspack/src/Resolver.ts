import type binding from '@rspack/binding';
import type { ResolveCallback } from './config/adapterRuleUse';
import { wrapDescriptionFileData } from './util/createDescriptionFileData';
import { fileURLToPath, isFileURL, toPath } from './util/fileURLToPath';

export type ResolveContext = {
  contextDependencies?: {
    add: (context: string) => void;
  };
  missingDependencies?: {
    add: (dependency: string) => void;
  };
  fileDependencies?: {
    add: (dependency: string) => void;
  };
  yield?: (request: ResolveRequest) => void;
  log?: (str: string) => void;
  stack?: Set<string>;
};

export type ResourceData = binding.JsResourceData;

type JsonValueTypes =
  null | string | number | boolean | JsonObjectTypes | JsonValueTypes[];

type JsonObjectTypes = { [index: string]: JsonValueTypes } & {
  [index: string]:
    | undefined
    | null
    | string
    | number
    | boolean
    | JsonObjectTypes
    | JsonValueTypes[];
};

export interface ResolveRequest {
  path: string;
  query: string;
  fragment: string;
  /** Parsed contents of the package description file, when available. */
  descriptionFileData?: JsonObjectTypes | null;
  descriptionFilePath?: string;
  fileDependencies?: string[];
  missingDependencies?: string[];
  contextDependencies?: string[];
}

// Reference: webpack/enhanced-resolve#255
// Handle fragment escaping in resolve results:
// - `#` can be escaped as `\0#` to prevent fragment parsing
// - enhanced-resolve resolves `#` ambiguously as both path and fragment
// - Example: `./some#thing` could resolve to `.../some.js#thing` or `.../some#thing.js`
// - When `#` is part of the path, it gets escaped as `\0#` in the result
// - We replace `\0#` with zero-width space + `#` (\u200b#) for compatibility
export function formatResolvedRequest(
  req: Pick<ResolveRequest, 'path' | 'query' | 'fragment'>,
): string {
  if (!req.path.includes('#') && !req.query.includes('#')) {
    return req.path + req.query + req.fragment;
  }
  return `${req.path.replace(/#/g, '\u200b#')}${req.query.replace(/#/g, '\u200b#')}${req.fragment}`;
}

export function normalizeResolveRequest(
  raw: binding.JsResolveRequest,
  deps?: {
    fileDependencies: string[];
    missingDependencies: string[];
  },
): ResolveRequest {
  const req = raw as ResolveRequest;
  if (raw.descriptionFileData !== undefined) {
    req.descriptionFileData = wrapDescriptionFileData(
      raw.descriptionFileData,
    ) as ResolveRequest['descriptionFileData'];
  }
  if (deps) {
    req.fileDependencies = deps.fileDependencies;
    req.missingDependencies = deps.missingDependencies;
  }
  return req;
}

function normalizePathAndRequest(
  parent: unknown,
  specifier: unknown,
): [string, string] {
  if (typeof parent !== 'string' && !(parent instanceof URL)) {
    throw new Error('path argument is not a string');
  }
  if (typeof specifier !== 'string' && !(specifier instanceof URL)) {
    throw new Error('request argument is not a string');
  }
  const resolvedPath =
    typeof parent !== 'string' || isFileURL(parent) ? toPath(parent) : parent;
  let resolvedRequest: string;
  if (typeof specifier !== 'string') {
    resolvedRequest = toPath(specifier);
  } else if (isFileURL(specifier)) {
    try {
      resolvedRequest = fileURLToPath(specifier);
    } catch {
      resolvedRequest = specifier;
    }
  } else {
    resolvedRequest = specifier;
  }
  return [resolvedPath, resolvedRequest];
}

export class Resolver {
  #binding: binding.JsResolver;

  constructor(binding: binding.JsResolver) {
    this.#binding = binding;
  }

  resolveSync(
    path: string | URL,
    request: string | URL,
    resolveContext?: ResolveContext,
  ): string | false;
  resolveSync(
    context: object,
    path: string | URL,
    request: string | URL,
    resolveContext?: ResolveContext,
  ): string | false;
  resolveSync(
    context: object | string | URL,
    path: string | URL | ResolveContext,
    request?: string | URL | ResolveContext,
    _resolveContext?: ResolveContext,
  ): string | false {
    let parent: unknown = path;
    let specifier: unknown = request;
    if (typeof context === 'string' || context instanceof URL) {
      specifier = path;
      parent = context;
    }
    const [resolvedPath, resolvedRequest] = normalizePathAndRequest(
      parent,
      specifier,
    );
    return this.#binding.resolveSync(resolvedPath, resolvedRequest) ?? false;
  }

  resolvePromise(
    path: string | URL,
    request: string | URL,
    resolveContext?: ResolveContext,
  ): Promise<string | false>;
  resolvePromise(
    context: object,
    path: string | URL,
    request: string | URL,
    resolveContext?: ResolveContext,
  ): Promise<string | false>;
  resolvePromise(
    context: object | string | URL,
    path: string | URL | ResolveContext,
    request?: string | URL | ResolveContext,
    resolveContext?: ResolveContext,
  ): Promise<string | false> {
    return new Promise((resolve, reject) => {
      const cb: ResolveCallback = (err, res) => {
        if (err) reject(err);
        else resolve(res as string | false);
      };
      if (typeof context === 'string' || context instanceof URL) {
        if (request !== undefined) {
          this.resolve(
            context,
            path as string | URL,
            request as ResolveContext,
            cb,
          );
        } else {
          this.resolve(context, path as string | URL, cb);
        }
      } else if (resolveContext !== undefined) {
        this.resolve(
          context,
          path as string | URL,
          request as string | URL,
          resolveContext,
          cb,
        );
      } else {
        this.resolve(
          context,
          path as string | URL,
          request as string | URL,
          cb,
        );
      }
    });
  }

  resolve(
    path: string | URL,
    request: string | URL,
    callback: ResolveCallback,
  ): void;
  resolve(
    path: string | URL,
    request: string | URL,
    resolveContext: ResolveContext,
    callback: ResolveCallback,
  ): void;
  resolve(
    context: object,
    path: string | URL,
    request: string | URL,
    callback: ResolveCallback,
  ): void;
  resolve(
    context: object,
    path: string | URL,
    request: string | URL,
    resolveContext: ResolveContext,
    callback: ResolveCallback,
  ): void;
  resolve(
    context: object | string | URL,
    path: string | URL | ResolveContext | ResolveCallback,
    request?: string | URL | ResolveContext | ResolveCallback,
    resolveContext?: ResolveContext | ResolveCallback,
    callback?: ResolveCallback,
  ): void {
    let parent: unknown = path;
    let specifier: unknown = request;
    let rc: ResolveContext | ResolveCallback | undefined = resolveContext;
    let cb: ResolveCallback | undefined = callback;

    // Fast path for the common 5-arg call: resolve(ctx, path, req, resolveCtx, cb).
    if (
      typeof cb === 'function' &&
      typeof context === 'object' &&
      context !== null &&
      !(context instanceof URL) &&
      typeof rc === 'object' &&
      rc !== null
    ) {
      // keep arguments as-is
    } else {
      if (typeof context === 'string' || context instanceof URL) {
        if (typeof cb !== 'function') {
          cb = rc as ResolveCallback | undefined;
        }
        rc = specifier as ResolveContext | ResolveCallback | undefined;
        specifier = parent;
        parent = context;
      }
      if (typeof rc === 'function') {
        cb = rc;
        rc = {};
      } else if (!rc || typeof rc !== 'object') {
        rc = {};
      }
      if (typeof cb !== 'function') {
        throw new TypeError('callback argument is not a function');
      }
    }

    const finalResolveContext = rc as ResolveContext;
    const finalCallback = cb;

    let resolvedPath: string;
    let resolvedRequest: string;
    try {
      [resolvedPath, resolvedRequest] = normalizePathAndRequest(
        parent,
        specifier,
      );
    } catch (err) {
      finalCallback(err as Error);
      return;
    }

    this.#binding.resolve(resolvedPath, resolvedRequest, (error, res) => {
      if (error) {
        finalCallback(error);
        return;
      }

      if (res?.fileDependencies) {
        for (const file of res.fileDependencies) {
          finalResolveContext.fileDependencies?.add(file);
        }
      }

      if (res?.missingDependencies) {
        for (const missing of res.missingDependencies) {
          finalResolveContext.missingDependencies?.add(missing);
        }
      }

      if (res?.error !== undefined) {
        finalCallback(new Error(res.error));
        return;
      }

      const req = res?.request
        ? normalizeResolveRequest(res.request, {
            fileDependencies: res.fileDependencies ?? [],
            missingDependencies: res.missingDependencies ?? [],
          })
        : undefined;

      if (typeof finalResolveContext.yield === 'function') {
        if (req) {
          finalResolveContext.yield(req);
        }
        finalCallback(null);
        return;
      }

      finalCallback(null, req ? formatResolvedRequest(req) : false, req);
    });
  }
}
