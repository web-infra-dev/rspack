import { isAbsolute } from 'node:path';
import type {
  AssetInfo,
  RawLoaderMetadata,
  RawModuleRuleUse,
  RawOptions,
} from '@rspack/binding';
import { getLightningcssLoaderOptions } from '../builtin-loader/lightningcss';
import { getSwcLoaderOptions } from '../builtin-loader/swc';
import type { Compilation } from '../Compilation';
import type { Compiler } from '../Compiler';
import type { LoaderObject } from '../loader-runner';
import {
  getWorkerCompilerOptions,
  serializeLoaderOptionsForParallel,
  useParallelLoaderV2,
  warnWorkerCompilerOptionsFallback,
} from '../loader-runner/parallel';
import { registerParallelLoader } from '../loader-runner/parallel-v2/service';
import { registerWorkerPool, setMaxWorkers } from '../worker/pool';
import type { Logger } from '../logging/Logger';
import type { Module } from '../Module';
import type { ResolveRequest } from '../Resolver';
import { deprecate, isNil } from '../util';
import type { InputFileSystem } from '../util/fs';
import type Hash from '../util/hash';
import {
  parseResource,
  parseResourceWithoutFragment,
} from '../util/identifier';
import type {
  Environment,
  Falsy,
  Mode,
  PublicPath,
  Resolve,
  RuleSetLoaderWithOptions,
  RuleSetUseItem,
  Target,
} from './types';

export const BUILTIN_LOADER_PREFIX = 'builtin:';

export interface ComposeJsUseOptions {
  context: RawOptions['context'];
  mode: RawOptions['mode'];
  experiments: RawOptions['experiments'];
  compiler: Compiler;
  loaderCache: boolean;
}

export interface RawSourceMap {
  /**
   * The version of the source map format, always 3
   */
  version: number;
  /**
   * A list of original sources used by the mappings field
   */
  sources: string[];
  /**
   * A string with the encoded mapping data
   */
  mappings: string;
  /**
   * The filename of the generated code that this source map is associated with
   */
  file: string;
  /**
   * An optional source root string, used for relocating source files on a server
   * or removing repeated values in the sources entry.
   */
  sourceRoot?: string;
  /**
   * An array containing the actual content of the original source files
   */
  sourcesContent?: string[];
  /**
   * A list of symbol names which may be used by the mappings field.
   */
  names: string[];
  /**
   * A unique identifier for debugging purposes
   */
  debugId?: string;
  /**
   * An array of indices into the sources array, indicating which sources
   * should be ignored by debuggers
   */
  ignoreList?: number[];
}

export interface AdditionalData {
  [index: string]: any;
}

export type LoaderContextCallback = (
  err?: Error | null,
  content?: string | Buffer,
  sourceMap?: string | RawSourceMap,
  additionalData?: AdditionalData,
) => void;

export type ErrorWithDetails = Error & { details?: string };

// aligned with https://github.com/webpack/webpack/blob/64e8e33151c3fabd3f1917851193e458a526e803/declarations/LoaderContext.d.ts#L19
export type ResolveCallback = (
  err: null | ErrorWithDetails,
  res?: string | false,
  req?: ResolveRequest,
) => void;

export interface DiagnosticLocation {
  /** Text for highlighting the location */
  text?: string;
  /** 1-based line */
  line: number;
  /** 0-based column in bytes */
  column: number;
  /** Length in bytes */
  length: number;
}

export interface Diagnostic {
  message: string;
  help?: string;
  sourceCode?: string;
  /**
   * Location to the source code.
   * If `sourceCode` is not provided, location will be omitted.
   */
  location?: DiagnosticLocation;
  /**
   * Optional filename to show.
   * If provided, it becomes the `StatsError.file` value in stats.
   */
  file?: string;
  severity: 'error' | 'warning';
}

export interface LoaderExperiments {
  /**
   * Emit an error or warning diagnostic without marking the current module as a compilation
   * failure.
   */
  emitDiagnostic(diagnostic: Diagnostic): void;
}

export interface ImportModuleOptions {
  /**
   * Specify a layer in which this module is placed/compiled
   */
  layer?: string;
  /**
   * The public path used for the built modules
   */
  publicPath?: PublicPath;
  /**
   * Target base uri
   */
  baseUri?: string;
}

export interface LoaderContext<OptionsType = {}> {
  /**
   * The version number of the loader API. Currently 2.
   * This is useful for providing backwards compatibility. Using the version you can specify
   * custom logic or fallbacks for breaking changes.
   */
  version: 2;
  /**
   * The path string of the current module.
   * @example `'/abc/resource.js?query#hash'`.
   */
  resource: string;
  /**
   * The path string of the current module, excluding the query and fragment parameters.
   * @example `'/abc/resource.js'` in `'/abc/resource.js?query#hash'`.
   */
  resourcePath: string;
  /**
   * The query parameter for the path string of the current module.
   * @example `'?query'` in `'/abc/resource.js?query#hash'`.
   */
  resourceQuery: string;
  /**
   * The fragment parameter of the current module's path string.
   * @example `'#hash'` in `'/abc/resource.js?query#hash'`.
   */
  resourceFragment: string;
  /**
   * Tells Rspack that this loader will be called asynchronously. Returns `this.callback`.
   */
  async(): LoaderContextCallback;
  /**
   * A function that can be called synchronously or asynchronously to return multiple results.
   * The expected arguments are:
   *
   * 1. The first parameter is an `Error` when the loader fails, or `null` or `undefined` when it
   * succeeds.
   * 2. The second parameter is the transformed content as a `string` or `Buffer`. It can be
   * omitted when reporting an error.
   * 3. The third parameter is an optional source map as a `string` or `RawSourceMap`.
   * 4. The fourth parameter is optional additional data. Rspack passes it as the third argument
   * to the next loader in the chain.
   */
  callback: LoaderContextCallback;
  /**
   * By default, the final build result produced for the current module by the entire loader chain
   * is cacheable. Passing `false` marks that result as non-cacheable. Calls from subsequent loaders
   * with `true` or no argument do not make it cacheable again; only `this.clearDependencies()`
   * resets this state.
   */
  cacheable(cacheable?: boolean): void;
  /**
   * Tells if source map should be generated. Since generating source maps can be an expensive task,
   * you should check if source maps are actually requested.
   */
  sourceMap: boolean;
  /**
   * The base path configured in Rspack config via `context`.
   */
  rootContext: string;
  /**
   * The directory path of the currently processed module, which changes with the
   * location of each processed module.
   * For example, if the loader is processing `/project/src/components/Button.js`,
   * then the value of `this.context` would be `/project/src/components`.
   * The value is `null` when the current module has no resource path.
   */
  context: string | null;
  /**
   * The index in the loaders array of the current loader.
   */
  loaderIndex: number;
  /**
   * A request string consisting of the loaders that follow the current loader
   * in the chain and the current resource, joined with `!`.
   */
  remainingRequest: string;
  /**
   * A request string consisting of the current loader, the loaders that follow it, and the current
   * resource, joined with `!`.
   */
  currentRequest: string;
  /**
   * A request string consisting of the loaders that precede the current loader, joined with `!`.
   * It does not include the current resource.
   */
  previousRequest: string;
  /**
   * The complete request string, consisting of all loaders and the current resource joined with
   * `!`. For example, if a `resource.js` is processed by `loader1.js` and `loader2.js`, the value
   * is `/path/to/loader1.js!/path/to/loader2.js!/path/to/resource.js`.
   */
  request: string;
  /**
   * An array containing all loaders applied to the current module. Each item
   * provides information such as the resolved request, path, query, and
   * options. The array can be modified during the pitch phase to adjust the
   * loader chain.
   */
  loaders: LoaderObject[];
  /**
   * The value of the `mode` configuration. It is `undefined` when `mode` is not configured, even
   * though Rspack applies production-oriented defaults in that case.
   */
  mode?: Mode;
  /**
   * A loader-facing target derived from the `target` configuration.
   */
  target?: Target;
  /**
   * Describes the capabilities supported by the target environment. By default, this is the
   * effective value of `output.environment`: Rspack infers capabilities from `target`, then
   * applies the explicit settings from `output.environment`.
   */
  environment: Environment;
  /**
   * Whether HMR is enabled.
   */
  hot?: boolean;
  /**
   * Get the options passed in by the loader's user.
   * @param schema To provide the best performance, Rspack does not perform the schema
   * validation. If your loader requires schema validation, please call schema-utils or
   * zod on your own.
   */
  getOptions(schema?: any): OptionsType;
  /**
   * Resolve a module specifier.
   * @param context The absolute path to a directory. This directory is used as the starting
   * location for resolving.
   * @param request The module specifier to be resolved.
   * @param callback Receives an error, the resolved path or `false`, and optional resolution
   * details.
   */
  resolve(context: string, request: string, callback: ResolveCallback): void;
  /**
   * Create a resolver like `this.resolve`. When the returned resolver is called without a
   * callback, it returns a Promise.
   * @param options Optional options used to customize the resolver.
   */
  getResolve(
    options?: Resolve,
  ): ((context: string, request: string, callback: ResolveCallback) => void) &
    ((context: string, request: string) => Promise<string | false | undefined>);
  /**
   * Get the logger of this compilation, through which messages can be logged.
   * @param name An optional name for the logger.
   */
  getLogger(name?: string): Logger;
  /**
   * Emit an error. Unlike `throw` and `this.callback(err)` in the loader, it does not mark the
   * current module as a compilation failure. It adds an error to Rspack's Compilation and displays
   * it on the command line at the end of this compilation.
   */
  emitError(error: Error): void;
  /**
   * Emit a warning.
   */
  emitWarning(warning: Error): void;
  /**
   * Emit a new file. This method allows you to create new files during the loader execution.
   */
  emitFile(
    name: string,
    content: string | Buffer,
    sourceMap?: string,
    assetInfo?: AssetInfo,
  ): void;
  /**
   * Add a file as a dependency on the loader results so that any changes to them can be listened to.
   * For example, `sass-loader`, `less-loader` use this trick to recompile when the imported style
   * files change.
   */
  addDependency(file: string): void;
  /**
   * Alias of `this.addDependency()`.
   */
  dependency(file: string): void;
  /**
   * Add the directory as a dependency for the loader results so that any changes to the
   * files in the directory can be listened to.
   */
  addContextDependency(context: string): void;
  /**
   * Add a currently non-existent file as a dependency of the loader result, so that its
   * creation and any changes can be listened. For example, when a new file is created at
   * that path, it will trigger a rebuild.
   */
  addMissingDependency(missing: string): void;
  /**
   * Clears all file, context, and missing dependencies collected by the loader chain. Build
   * dependencies are not cleared. This also resets `cacheable` to `true`, overriding any earlier
   * call to `this.cacheable(false)`. Only use this method when the current loader will register
   * every dependency required by the final result.
   */
  clearDependencies(): void;
  /**
   * Get a copy of all files the loader currently watches as dependencies.
   */
  getDependencies(): string[];
  /**
   * Get a copy of all directories the loader currently watches as context dependencies.
   */
  getContextDependencies(): string[];
  /**
   * Get a copy of all paths to files that the loader is watching but that do not exist yet.
   */
  getMissingDependencies(): string[];
  /**
   * Add a file as a build dependency of the loader result.
   * Build dependencies invalidate the persistent cache when they change.
   */
  addBuildDependency(file: string): void;
  /**
   * Compile and execute a module at the build time.
   * This is an alternative lightweight solution for the child compiler.
   * `importModule` will return a Promise if no callback is provided.
   *
   * @example
   * ```ts
   * const modulePath = path.resolve(__dirname, 'some-module.ts');
   * const moduleExports = await this.importModule(modulePath, {
   *   // optional options
   * });
   * ```
   */
  importModule<T = any>(
    request: string,
    options: ImportModuleOptions | undefined,
    callback: (err?: null | Error, exports?: T) => any,
  ): void;
  importModule<T = any>(
    request: string,
    options?: ImportModuleOptions,
  ): Promise<T>;
  /**
   * Access to the `compilation` object's `inputFileSystem` property.
   */
  fs: InputFileSystem;
  /**
   * This is an experimental API and maybe subject to change.
   * @experimental
   */
  experiments: LoaderExperiments;
  /**
   * Access to some utilities.
   */
  utils: {
    /**
     * Return a new request string using absolute paths when possible.
     */
    absolutify: (context: string, request: string) => string;
    /**
     * Return a new request string avoiding absolute paths when possible.
     */
    contextify: (context: string, request: string) => string;
    /**
     * Return a new Hash object from provided hash function.
     */
    createHash: (algorithm?: string) => Hash;
  };
  /**
   * The value depends on the loader configuration:
   * - If the current loader was configured with an options object, `this.query` will
   * point to that object.
   * - If the current loader has no options, but was invoked with a query string, this
   * will be a string starting with `?`.
   */
  query: string | OptionsType;
  /**
   * A data object shared between the pitch and the normal phase.
   */
  data: unknown;
  /**
   * Access to the current Compiler object of Rspack.
   */
  _compiler: Compiler;
  /**
   * Access to the current Compilation object of Rspack.
   */
  _compilation: Compilation;
  /**
   * @deprecated Hacky access to the Module object being loaded.
   */
  _module: Module;
  /**
   * Note: This is not a Rspack public API, maybe removed in future.
   * Store some data from loader, and consume it from parser, it may be removed in the future
   *
   * @internal
   */
  __internal__setParseMeta: (key: string, value: string) => void;
}

export type LoaderDefinitionFunction<
  OptionsType = {},
  ContextAdditions = {},
> = (
  this: LoaderContext<OptionsType> & ContextAdditions,
  content: string,
  sourceMap?: string | RawSourceMap,
  additionalData?: AdditionalData,
) => string | void | Buffer | Promise<string | Buffer | void>;

export type PitchLoaderDefinitionFunction<
  OptionsType = {},
  ContextAdditions = {},
> = (
  this: LoaderContext<OptionsType> & ContextAdditions,
  remainingRequest: string,
  previousRequest: string,
  data: object,
) => string | void | Buffer | Promise<string | Buffer | void>;

/**
 * Defines a loader for Rspack.
 * A loader is a transformer that converts various types of modules into Rspack
 * supported types. By using different kinds of loaders, you can extend Rspack to
 * process additional module types, including JSX, Markdown, Sass, Less, and more.
 *
 * @template OptionsType - The type of options that the loader accepts
 * @template ContextAdditions - Additional properties to add to the loader context
 *
 * @example
 * ```ts
 * import type { LoaderDefinition } from '@rspack/core';
 *
 * type MyLoaderOptions = {
 *   foo: string;
 * };
 *
 * const myLoader: LoaderDefinition<MyLoaderOptions> = function(source) {
 *   return someOperation(source);
 * };
 *
 * export default myLoader;
 * ```
 */
export type LoaderDefinition<
  OptionsType = {},
  ContextAdditions = {},
> = LoaderDefinitionFunction<OptionsType, ContextAdditions> & {
  raw?: false;
  pitch?: PitchLoaderDefinitionFunction;
};

export function createRawModuleRuleUses(
  uses: RuleSetUseItem | RuleSetUseItem[],
  path: string,
  options: ComposeJsUseOptions,
  isFuncUse = false,
): RawModuleRuleUse[] {
  const normalizeRuleSetUseItem = (
    item: RuleSetUseItem,
  ): RuleSetLoaderWithOptions | Falsy =>
    typeof item === 'string' ? { loader: item } : item;
  const allUses = Array.isArray(uses)
    ? [...uses].map(normalizeRuleSetUseItem)
    : [normalizeRuleSetUseItem(uses)];
  return createRawModuleRuleUsesImpl(allUses, path, options, isFuncUse);
}

export type GetLoaderOptions = (
  o: RuleSetLoaderWithOptions['options'],
  options: ComposeJsUseOptions,
) => RuleSetLoaderWithOptions['options'];

function getBuiltinLoaderOptions(
  identifier: string,
  o: RuleSetLoaderWithOptions['options'],
  options: ComposeJsUseOptions,
): RuleSetLoaderWithOptions['options'] {
  if (identifier.startsWith(`${BUILTIN_LOADER_PREFIX}swc-loader`)) {
    return getSwcLoaderOptions(o, options);
  }

  if (identifier.startsWith(`${BUILTIN_LOADER_PREFIX}swc-next`)) {
    if (o && typeof o === 'object') {
      const plugins =
        (o as { plugins?: unknown; plugin?: unknown }).plugins ??
        (o as { plugin?: unknown }).plugin;
      if (Array.isArray(plugins) && plugins.length > 0) {
        registerWorkerPool(options.compiler);
      }
    }
    return o;
  }

  if (identifier.startsWith(`${BUILTIN_LOADER_PREFIX}lightningcss-loader`)) {
    return getLightningcssLoaderOptions(o, options);
  }

  return o;
}

export function serializeLoaderOptionsForCache(
  options: unknown,
): string | undefined {
  try {
    return (
      JSON.stringify(options, function (key, value: unknown) {
        const original: unknown = this[key];
        // JSON can omit or coerce values that a loader can still observe.
        if (
          typeof original === 'function' ||
          typeof value === 'function' ||
          typeof value === 'symbol' ||
          (typeof value === 'number' &&
            (!Number.isFinite(value) || Object.is(value, -0))) ||
          // An explicit undefined can override a default, e.g. sourceMap.
          (value === undefined && this === options) ||
          !Object.is(original, value)
        ) {
          throw new TypeError('Loader options are not JSON serializable');
        }
        if (
          value !== null &&
          typeof value === 'object' &&
          !Array.isArray(value)
        ) {
          const prototype = Object.getPrototypeOf(value);
          if (prototype !== Object.prototype && prototype !== null) {
            throw new TypeError('Loader options are not JSON serializable');
          }
        }
        return value;
      }) ?? ''
    );
  } catch {
    return undefined;
  }
}

function serializeLoaderCacheVersion(
  options: unknown,
  version: string | undefined,
): string | undefined {
  const serializedOptions = serializeLoaderOptionsForCache(options);
  if (serializedOptions === undefined) {
    return undefined;
  }
  return JSON.stringify({
    options: serializedOptions,
    version,
  });
}

function serializeBuiltinLoaderOptions(
  options: unknown,
  loader: string,
): string {
  return JSON.stringify(
    options,
    function (key, value: unknown) {
      const original: unknown = this[key];
      if (
        typeof original === 'function' ||
        typeof value === 'function' ||
        typeof value === 'symbol'
      ) {
        const target = key ? `option "${key}"` : 'options';
        throw new TypeError(
          `Invalid ${target} for "${loader}": expected a JSON-serializable value, got ${typeof original}.`,
        );
      }
      return value;
    },
    2,
  );
}

function createRawModuleRuleUsesImpl(
  uses: (RuleSetLoaderWithOptions | Falsy)[],
  path: string,
  options: ComposeJsUseOptions,
  isFuncUse: boolean,
): RawModuleRuleUse[] {
  if (!uses.length) {
    return [];
  }

  const filteredUses = uses.filter((use): use is RuleSetLoaderWithOptions =>
    Boolean(use),
  );
  return filteredUses.map((use, index) => {
    let o: string | undefined;
    let fingerprintOptions = use.options;
    let isBuiltin = false;
    if (use.loader.startsWith(BUILTIN_LOADER_PREFIX)) {
      const temp = getBuiltinLoaderOptions(use.loader, use.options, options);
      fingerprintOptions = temp;
      // keep json with indent so miette can show pretty error
      o = isNil(temp)
        ? undefined
        : typeof temp === 'string'
          ? temp
          : serializeBuiltinLoaderOptions(temp, use.loader);
      isBuiltin = true;
    }

    const cacheConfig = normalizeLoaderCacheOptions(
      use.cache,
      `${path}[${index}].cache`,
    );
    const cacheVersion =
      options.loaderCache && cacheConfig
        ? serializeLoaderCacheVersion(fingerprintOptions, cacheConfig.version)
        : undefined;
    const codeFilter = createRawLoaderCodeFilter(
      use.codeFilter,
      `${path}[${index}].codeFilter`,
    );
    if (use.parallel && (!use.options || typeof use.options !== 'object')) {
      throw new Error(
        `\`Rule.use.parallel\` requires \`Rule.use.options\` to be an object.\nHowever the received value is \`${use.options}\` under option path \`${path}[${index}]\`\nInternally, parallelism is provided by passing \`Rule.use.ident\` to the loader as an identifier to ident the parallelism option\nYou can either replace the \`Rule.use.loader\` with \`Rule.use.options = {}\` or remove \`Rule.use.parallel\`.`,
      );
    }
    let parallel = createRawLoaderParallel(use.parallel);
    let optionsSerialized: Buffer | undefined;
    if (useParallelLoaderV2() && parallel) {
      const workerOptions = getWorkerCompilerOptions(options.compiler);
      if (workerOptions.error !== undefined) {
        warnWorkerCompilerOptionsFallback(
          options.compiler,
          workerOptions.error,
        );
        parallel = undefined;
      } else {
        if (!isBuiltin) {
          optionsSerialized = serializeLoaderOptionsForParallel(use.options);
        }
        registerParallelLoader(options.compiler);
      }
    }
    const hasLoaderMetadata =
      cacheVersion !== undefined ||
      codeFilter !== undefined ||
      parallel !== undefined;
    const { loader, ident } = resolveStringifyLoaders(
      use,
      `${path}[${index}]`,
      options.compiler,
      hasLoaderMetadata,
      isFuncUse,
      isBuiltin,
    );
    const metadata: RawLoaderMetadata | undefined = hasLoaderMetadata
      ? {
          cacheVersion,
          codeFilter,
          parallel,
          optionsSerialized,
        }
      : undefined;
    return {
      loader,
      options: o,
      ident,
      metadata,
    };
  });
}

function normalizeLoaderCacheOptions(
  cache: RuleSetLoaderWithOptions['cache'],
  configPath: string,
): { version?: string } | undefined {
  if (cache === undefined || cache === false) return undefined;
  if (cache === true) return {};
  if (typeof cache !== 'object' || cache === null || Array.isArray(cache)) {
    throw new Error(`Expected a boolean or object at \`${configPath}\`.`);
  }
  if (cache.version !== undefined && typeof cache.version !== 'string') {
    throw new Error(`Expected a string at \`${configPath}.version\`.`);
  }
  return {
    version: cache.version,
  };
}

function createRawLoaderCodeFilter(
  codeFilter: RuleSetLoaderWithOptions['codeFilter'],
  path: string,
): string | RegExp | undefined {
  if (codeFilter === undefined) return undefined;
  if (typeof codeFilter === 'string' || codeFilter instanceof RegExp) {
    return codeFilter;
  }
  throw new Error(`Expected a string or RegExp at \`${path}\`.`);
}

function createRawLoaderParallel(
  parallel: RuleSetLoaderWithOptions['parallel'],
): RawLoaderMetadata['parallel'] {
  if (!parallel) return undefined;
  if (parallel === true) return true;
  if (typeof parallel === 'object') {
    const { maxWorkers } = parallel;
    if (maxWorkers !== undefined) {
      deprecate(
        '`Rule.use.parallel.maxWorkers` is deprecated. Use `parallel: true` and configure `rspack.setGlobalOptions({ workerPool: { maxWorkers } })` instead.',
      );
      if (
        typeof maxWorkers === 'number' &&
        maxWorkers !== 0 &&
        Number.isFinite(maxWorkers)
      ) {
        setMaxWorkers(maxWorkers, true);
      }
    }
    return true;
  }
  return undefined;
}

function resolveStringifyLoaders(
  use: RuleSetLoaderWithOptions,
  path: string,
  compiler: Compiler,
  hasLoaderMetadata: boolean,
  isFuncUse: boolean,
  isBuiltin: boolean,
): { loader: string; ident?: string } {
  const obj = parseResource(use.loader);
  if (
    !isBuiltin &&
    !isNil(use.options) &&
    !obj.query &&
    /^#[^?]*[/\\]/.test(obj.fragment) &&
    isAbsolute(use.loader)
  ) {
    // The hash in an absolute loader directory belongs to the path.
    obj.path = parseResourceWithoutFragment(use.loader).path;
    obj.fragment = '';
  }
  let ident = use.ident;
  let declaredOptionlessIdent: string | undefined;
  let definedIdent: string | undefined;

  if (use.options === null || use.options === undefined) {
    // Static rules snapshot loader_references into ModuleOptions.loader_references
    // before compilation starts; functional Rule.use runs dynamically per module
    // where a fallback path ident would not reach Rust's static map and could
    // collide with object options sharing the same rule path.
    if (!isFuncUse && !obj.query && hasLoaderMetadata) {
      ident = use.ident ?? path;
      declaredOptionlessIdent = ident;
      if (isBuiltin) {
        obj.query = `??${ident}`;
      }
    }
  } else if (typeof use.options === 'string') obj.query = `?${use.options}`;
  else if (use.ident) obj.query = `??${(ident = use.ident)}`;
  else if (typeof use.options === 'object' && use.options.ident)
    obj.query = `??${(ident = use.options.ident)}`;
  else if (typeof use.options === 'object') obj.query = `??${(ident = path)}`;
  else obj.query = `?${JSON.stringify(use.options)}`;

  if (use.options && typeof use.options === 'object') {
    if (!ident) ident = '[[missing ident]]';
    compiler.__internal__ruleSet.references.set(ident, use.options);
    if (ident !== '[[missing ident]]') {
      definedIdent = ident;
    }
  } else if (declaredOptionlessIdent) {
    // Record declared optionless idents (and overwrite any previous options) so
    // JS LoaderObject can distinguish them from unknown inline ??idents.
    compiler.__internal__ruleSet.references.set(
      declaredOptionlessIdent,
      undefined,
    );
    definedIdent = declaredOptionlessIdent;
  }

  return {
    loader: obj.path + obj.query + obj.fragment,
    ident: definedIdent,
  };
}
