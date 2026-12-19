import type { GetLoaderOptions } from '../../config/adapterRuleUse';
import { resolveCollectTypeScriptInfo } from './collectTypeScriptInfo';
import { resolvePluginImport } from './pluginImport';

export type {
  SwcLoaderEnvConfig,
  SwcLoaderEsParserConfig,
  SwcLoaderJscConfig,
  SwcLoaderModuleConfig,
  SwcLoaderOptions,
  SwcLoaderParserConfig,
  SwcLoaderTransformConfig,
  SwcLoaderTsParserConfig,
} from './types';

function defaultTargetFromRspackTargets(targets: Record<string, string>) {
  const REMAP: Record<string, string | null> = {
    and_chr: 'chrome',
    and_ff: 'firefox',
    ie_mob: 'ie',
    ios_saf: 'ios',
    op_mob: 'opera',
    and_qq: null,
    and_uc: null,
    baidu: null,
    bb: null,
    kaios: null,
    op_mini: null,
  };
  const result: Record<string, string> = {};
  for (const [k, version] of Object.entries(targets)) {
    const remap = REMAP[k];
    if (remap === null) continue;
    const name = remap || k;
    result[name] = version;
  }
  return result;
}

// Deep-copies plain objects and arrays and keeps every other value as is.
// `structuredClone` is not used because it throws on values such as functions,
// which must reach option validation to get its "JSON-serializable" error.
function clonePlainData<T>(value: T, seen = new WeakMap<object, unknown>()): T {
  if (typeof value !== 'object' || value === null) return value;
  if (seen.has(value)) return seen.get(value) as T;
  if (Array.isArray(value)) {
    const copy: unknown[] = [];
    seen.set(value, copy);
    for (const item of value) copy.push(clonePlainData(item, seen));
    return copy as T;
  }
  const proto = Object.getPrototypeOf(value);
  if (proto !== Object.prototype && proto !== null) return value;
  const copy: Record<string, unknown> = Object.create(proto);
  seen.set(value, copy);
  for (const key of Object.keys(value)) {
    copy[key] = clonePlainData((value as Record<string, unknown>)[key], seen);
  }
  return copy as T;
}

export const getSwcLoaderOptions: GetLoaderOptions = (o, composeOptions) => {
  // Work on a deep copy: the same options object can be shared by several
  // rules or compilers, and normalizing it in place leaks results between
  // them (e.g. `exportedEnum: true` becomes 'const-only' on a second pass, or
  // one compiler's default `jsc.target` is reused by another).
  const options = clonePlainData(o ?? {});
  if (typeof options === 'object') {
    // enable `disableAllLints` by default to reduce performance overhead
    options.jsc ??= {};
    options.jsc.experimental ??= {};
    options.jsc.experimental.disableAllLints ??= true;

    // Default target derived from rspack target
    if (
      options.env?.targets === undefined &&
      options.jsc?.target === undefined
    ) {
      if (composeOptions.compiler.target?.targets) {
        options.env ??= {};
        options.env.targets ??= defaultTargetFromRspackTargets(
          composeOptions.compiler.target.targets,
        );
      } else if (composeOptions.compiler.target?.esVersion) {
        const { esVersion } = composeOptions.compiler.target;
        options.jsc.target ??= esVersion >= 2015 ? `es${esVersion}` : 'es5';
      }
    }

    // resolve top-level `collectTypeScriptInfo` options (stable API)
    if (options.collectTypeScriptInfo) {
      options.collectTypeScriptInfo = resolveCollectTypeScriptInfo(
        options.collectTypeScriptInfo,
      );
    }

    // resolve `transformImport` options (top-level, stable API)
    if (options.transformImport) {
      options.transformImport = resolvePluginImport(options.transformImport);
    }

    // resolve `rspackExperiments.import` options (deprecated, backward compat)
    const { rspackExperiments } = options;
    if (rspackExperiments) {
      if (rspackExperiments.import || rspackExperiments.pluginImport) {
        rspackExperiments.import = resolvePluginImport(
          rspackExperiments.import || rspackExperiments.pluginImport,
        );
      }
    }
  }
  return options;
};
