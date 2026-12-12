import {
  type BuiltinPlugin,
  BuiltinPluginName,
  type RawExternalItemFnCtx,
  type RawExternalItemFnResult,
  type RawExternalItemObject,
  type RawExternalsPluginOptions,
} from '@rspack/binding';

import type {
  ExternalItem,
  ExternalItemFunctionData,
  ExternalItemObjectKnown,
  ExternalItemValue,
  Externals,
} from '..';
import { getRawResolve } from '../config/adapter';
import type { ResolveCallback } from '../config/adapterRuleUse';
import type { ResolveRequest } from '../Resolver';
import { resolveLayerExternals } from '../util/resolveLayerExternals';
import { createBuiltinPlugin, RspackBuiltinPlugin } from './base';

export class ExternalsPlugin extends RspackBuiltinPlugin {
  name = BuiltinPluginName.ExternalsPlugin;

  #resolveRequestCache = new Map<string, ResolveRequest>();

  constructor(
    private type: string,
    private externals: Externals,
    private placeInInitial?: boolean,
    private fallbackType?: string,
  ) {
    super();
  }

  raw(): BuiltinPlugin | undefined {
    const type = this.type;
    const externals = this.externals;
    const raw: RawExternalsPluginOptions = {
      type,
      fallbackType: this.fallbackType,
      externals: (Array.isArray(externals) ? externals : [externals])
        .filter(Boolean)
        .map((item) => this.#getRawExternalItem(item)),
      placeInInitial: this.placeInInitial ?? false,
    };
    return createBuiltinPlugin(this.name, raw);
  }

  #processResolveResult = (
    text: string | undefined,
  ): ResolveRequest | undefined => {
    if (!text) return undefined;

    let resolveRequest = this.#resolveRequestCache.get(text);
    if (!resolveRequest) {
      resolveRequest = JSON.parse(text) as ResolveRequest;
      this.#resolveRequestCache.set(text, resolveRequest);
    }
    return resolveRequest;
  };

  // Reference: webpack/enhanced-resolve#255
  // Handle fragment escaping in resolve results:
  // - `#` can be escaped as `\0#` to prevent fragment parsing
  // - enhanced-resolve resolves `#` ambiguously as both path and fragment
  // - Example: `./some#thing` could resolve to `.../some.js#thing` or `.../some#thing.js`
  // - When `#` is part of the path, it gets escaped as `\0#` in the result
  // - We replace `\0#` with zero-width space + `#` (\u200b#) for compatibility
  #processRequest(req: ResolveRequest): string {
    if (!req.path.includes('#') && !req.query.includes('#')) {
      return req.path + req.query + req.fragment;
    }
    return `${req.path.replace(/#/g, '\u200b#')}${req.query.replace(/#/g, '\u200b#')}${req.fragment}`;
  }

  #getRawExternalItem = (item: ExternalItem | undefined): RawExternalItem => {
    if (typeof item === 'string' || item instanceof RegExp) {
      return item;
    }

    if (typeof item === 'function') {
      const processResolveResult = this.#processResolveResult;
      const processRequest = this.#processRequest;

      return (ctx: RawExternalItemFnCtx) => {
        return new Promise((resolve, reject) => {
          const data = ctx.data();
          const contextInfo: NonNullable<
            ExternalItemFunctionData['contextInfo']
          > = data.contextInfo;
          contextInfo.issuerLayer ??= null;
          const promise = item(
            {
              request: data.request,
              dependencyType: data.dependencyType,
              context: data.context,
              contextInfo,
              getResolve: (options) => {
                const rawResolve = options ? getRawResolve(options) : undefined;
                const resolve = ctx.getResolve(rawResolve);

                function resolveFunction(
                  context: string,
                  request: string,
                  callback: ResolveCallback,
                ): void;
                function resolveFunction(
                  context: string,
                  request: string,
                ): Promise<string | undefined>;
                function resolveFunction(
                  context: string,
                  request: string,
                  callback?: ResolveCallback,
                ): void | Promise<string | undefined> {
                  if (callback) {
                    resolve(context, request, (error, text) => {
                      if (error) {
                        callback(error);
                      } else {
                        const req = processResolveResult(text);
                        callback(
                          null,
                          req ? processRequest(req) : false,
                          req ? { ...req } : undefined,
                        );
                      }
                    });
                  } else {
                    return new Promise<string | undefined>(
                      (promiseResolve, promiseReject) => {
                        resolve(context, request, (error, text) => {
                          if (error) {
                            promiseReject(error);
                          } else {
                            const req = processResolveResult(text);
                            promiseResolve(
                              req ? processRequest(req) : undefined,
                            );
                          }
                        });
                      },
                    );
                  }
                }
                return resolveFunction;
              },
            },
            (err, result, type) => {
              if (err) reject(err);
              resolve({
                result: getRawExternalItemValueFormFnResult(result),
                externalType: type,
              });
            },
          ) as Promise<ExternalItemValue> | ExternalItemValue | undefined;
          if ((promise as Promise<ExternalItemValue>)?.then) {
            (promise as Promise<ExternalItemValue>).then(
              (result) =>
                resolve({
                  result: getRawExternalItemValueFormFnResult(result),
                  externalType: undefined,
                }),
              (e) => reject(e),
            );
          } else if (item.length === 1) {
            // No callback and no promise returned, regarded as a synchronous function
            resolve({
              result: getRawExternalItemValueFormFnResult(
                promise as ExternalItemValue | undefined,
              ),
              externalType: undefined,
            });
          }
        });
      };
    }
    if (typeof item === 'object') {
      const { byLayer } = item as ExternalItemObjectKnown;
      if (
        typeof byLayer === 'function' ||
        (byLayer &&
          typeof byLayer === 'object' &&
          Object.values(byLayer).some(
            (branch) => typeof branch !== 'object' || branch instanceof RegExp,
          ))
      ) {
        const cache = new Map<string | null, RawExternalItem>();
        return async (
          ctx: RawExternalItemFnCtx,
        ): Promise<RawExternalItemFnResult> => {
          const { request, contextInfo } = ctx.data();
          const layer = contextInfo.issuerLayer ?? null;
          let raw = cache.get(layer);
          if (raw === undefined) {
            raw = this.#getRawExternalItem(resolveLayerExternals(item, layer));
            cache.set(layer, raw);
          }
          if (typeof raw === 'function') return await raw(ctx);
          let result: RawExternalItemFnResult['result'];
          if (typeof raw === 'string') {
            if (raw === request) result = request;
          } else if (raw instanceof RegExp) {
            raw.lastIndex = 0;
            if (raw.test(request)) result = request;
            raw.lastIndex = 0;
          } else {
            const values = raw.byLayer?.[layer ?? 'null'] ?? raw.values;
            if (Object.hasOwn(values, request)) result = values[request];
          }
          return { result, externalType: undefined };
        };
      }
      return {
        values: getRawExternalObject(resolveLayerExternals(item, 'default')),
        byLayer:
          byLayer &&
          Object.fromEntries(
            Object.keys(byLayer).map((layer) => [
              layer,
              getRawExternalObject(resolveLayerExternals(item, layer)),
            ]),
          ),
      };
    }
    throw new TypeError(`Unexpected type of external item: ${typeof item}`);
  };
}

type ArrayType<T> = T extends (infer R)[] ? R : never;
type RawExternalItem = ArrayType<RawExternalsPluginOptions['externals']>;
type RawExternalItemValue = RawExternalItemObject['values'][string];

function getRawExternalObject(
  item: ExternalItem,
): RawExternalItemObject['values'] {
  return Object.fromEntries(
    Object.entries(item).map(([key, value]) => [
      key,
      getRawExternalItemValue(value),
    ]),
  );
}

function getRawExternalItemValueFormFnResult(result?: ExternalItemValue) {
  return result === undefined ? result : getRawExternalItemValue(result);
}

function getRawExternalItemValue(
  value: ExternalItemValue,
): RawExternalItemValue {
  if (value && typeof value === 'object' && !Array.isArray(value)) {
    return Object.fromEntries(
      Object.entries(value)
        .filter(([, v]) => v !== undefined)
        .map(([k, v]) => [k, Array.isArray(v) ? v : [v]]),
    );
  }
  return value;
}
