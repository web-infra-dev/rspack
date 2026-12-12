import type binding from '@rspack/binding';
import type { ResolveCallback } from './config/adapterRuleUse';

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
  if (deps) {
    req.fileDependencies = deps.fileDependencies;
    req.missingDependencies = deps.missingDependencies;
  }
  return req;
}

export class Resolver {
  #binding: binding.JsResolver;

  constructor(binding: binding.JsResolver) {
    this.#binding = binding;
  }

  resolveSync(_context: object, path: string, request: string): string | false {
    return this.#binding.resolveSync(path, request) ?? false;
  }

  resolve(
    _context: object,
    path: string,
    request: string,
    resolveContext: ResolveContext,
    callback: ResolveCallback,
  ): void {
    this.#binding.resolve(path, request, (error, res) => {
      if (error) {
        callback(error);
        return;
      }

      if (res?.fileDependencies) {
        for (const file of res.fileDependencies) {
          resolveContext?.fileDependencies?.add(file);
        }
      }

      if (res?.missingDependencies) {
        for (const missing of res.missingDependencies) {
          resolveContext?.missingDependencies?.add(missing);
        }
      }

      if (res?.error !== undefined) {
        callback(new Error(res.error));
        return;
      }

      const req = res?.request
        ? normalizeResolveRequest(res.request, {
            fileDependencies: res.fileDependencies ?? [],
            missingDependencies: res.missingDependencies ?? [],
          })
        : undefined;

      callback(null, req ? formatResolvedRequest(req) : false, req);
    });
  }
}
