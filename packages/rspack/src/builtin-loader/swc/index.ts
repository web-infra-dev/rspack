import type { GetLoaderOptions } from '../../config/adapterRuleUse';
import {
  encodeVersion,
  sharesVersionsWithAndroid,
} from '../../util/targetsVersion';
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
    if (result[name] !== undefined && sharesVersionsWithAndroid(name)) {
      const previous = encodeVersion(result[name]);
      const next = encodeVersion(version);
      if (next === null || (previous !== null && next >= previous)) continue;
    }
    result[name] = version;
  }
  return result;
}

function canNormalizeObject(value: unknown): value is Record<string, any> {
  return (
    value === undefined ||
    value === null ||
    (typeof value === 'object' && !Array.isArray(value))
  );
}

// Do not mutate `o` or any of its nested objects: the same options object may
// be shared across rules or compilers (e.g. re-normalizing `exportedEnum` or
// leaking compiler-derived `jsc.target` / `env.targets`). Always construct new
// objects along any nested path that is modified.
export const getSwcLoaderOptions: GetLoaderOptions = (o, composeOptions) => {
  if (!canNormalizeObject(o)) {
    return o;
  }

  const raw = o ?? {};
  const options: Record<string, any> = { ...raw };

  let jsc: Record<string, any> | undefined;
  if (canNormalizeObject(raw.jsc)) {
    jsc = { ...raw.jsc };
    if (canNormalizeObject(raw.jsc?.experimental)) {
      // enable `disableAllLints` by default to reduce performance overhead
      jsc.experimental = {
        ...raw.jsc?.experimental,
        disableAllLints: raw.jsc?.experimental?.disableAllLints ?? true,
      };
    }
    options.jsc = jsc;
  }

  // Default target derived from rspack target
  if (raw.env?.targets === undefined && raw.jsc?.target === undefined) {
    if (composeOptions.compiler.target?.targets) {
      if (canNormalizeObject(raw.env)) {
        options.env = {
          ...raw.env,
          targets: defaultTargetFromRspackTargets(
            composeOptions.compiler.target.targets,
          ),
        };
      }
    } else if (composeOptions.compiler.target?.esVersion && jsc) {
      const { esVersion } = composeOptions.compiler.target;
      jsc.target = esVersion >= 2015 ? `es${esVersion}` : 'es5';
    }
  }

  // resolve top-level `collectTypeScriptInfo` options (stable API)
  if (raw.collectTypeScriptInfo) {
    options.collectTypeScriptInfo = resolveCollectTypeScriptInfo(
      raw.collectTypeScriptInfo,
    );
  }

  // resolve `transformImport` options (top-level, stable API)
  if (raw.transformImport) {
    options.transformImport = resolvePluginImport(raw.transformImport);
  }

  // resolve `rspackExperiments.import` options (deprecated, backward compat)
  if (raw.rspackExperiments && canNormalizeObject(raw.rspackExperiments)) {
    const pluginImport =
      raw.rspackExperiments.import || raw.rspackExperiments.pluginImport;
    if (pluginImport) {
      options.rspackExperiments = {
        ...raw.rspackExperiments,
        import: resolvePluginImport(pluginImport),
      };
    }
  }

  return options;
};
