import type binding from '@rspack/binding';
import { encodeVersion } from '../../util/targetsVersion';
import type { Targets } from './index';

const SUPPORTED_BROWSERS = new Set([
  'android',
  'chrome',
  'edge',
  'firefox',
  'ie',
  'ios_saf',
  'opera',
  'safari',
  'samsung',
]);

// Minimum browser versions corresponding to ECMAScript editions (ES2016–ES2024).
// ES5 and ES2015 fall back to `'fully supports es6'`.
const ES_VERSION_TARGETS: Record<number, Targets> = {
  2016: {
    chrome: '52',
    edge: '15',
    firefox: '54',
    ios_saf: '10.3',
    opera: '39',
    safari: '10.3',
    samsung: '6.2',
  },
  2017: {
    chrome: '57',
    edge: '15',
    firefox: '54',
    ios_saf: '11',
    opera: '44',
    safari: '11',
    samsung: '6.2',
  },
  2018: {
    chrome: '64',
    edge: '79',
    firefox: '78',
    ios_saf: '12',
    opera: '51',
    safari: '12',
    samsung: '8.2',
  },
  2019: {
    chrome: '73',
    edge: '79',
    firefox: '78',
    ios_saf: '12.1',
    opera: '60',
    safari: '12.1',
    samsung: '11.1',
  },
  2020: {
    chrome: '80',
    edge: '80',
    firefox: '80',
    ios_saf: '13.1',
    opera: '67',
    safari: '13.1',
    samsung: '13',
  },
  2021: {
    chrome: '85',
    edge: '85',
    firefox: '80',
    ios_saf: '14.1',
    opera: '71',
    safari: '14.1',
    samsung: '14',
  },
  2022: {
    chrome: '94',
    edge: '94',
    firefox: '93',
    ios_saf: '15.4',
    opera: '80',
    safari: '15.4',
    samsung: '17',
  },
  2023: {
    chrome: '110',
    edge: '110',
    firefox: '115',
    ios_saf: '16.4',
    opera: '96',
    safari: '16.4',
    samsung: '21',
  },
  2024: {
    chrome: '119',
    edge: '119',
    firefox: '128',
    ios_saf: '17.4',
    opera: '105',
    safari: '17.4',
    samsung: '25',
  },
};

export function encodeTargets(
  targets: Targets,
): binding.RawLightningCssBrowsers {
  return Object.fromEntries(
    Object.entries(targets).map(([k, v]) => [k, encodeVersion(v)]),
  );
}

export function defaultTargetsFromRspackTargets(
  targets: Record<string, string>,
): binding.RawLightningCssBrowsers | undefined {
  const REMAP: Record<string, string | null> = {
    and_chr: 'chrome',
    and_ff: 'firefox',
    ie_mob: 'ie',
    op_mob: 'opera',
    and_qq: null,
    and_uc: null,
    baidu: null,
    bb: null,
    kaios: null,
    op_mini: null,
  };
  const result: Record<string, number> = {};
  let hasAny = false;
  for (const [k, v] of Object.entries(targets)) {
    const remap = REMAP[k];
    if (remap === null) continue;
    const name = remap || k;
    if (!SUPPORTED_BROWSERS.has(name)) continue;
    const version = encodeVersion(v);
    if (version === null) continue;
    if (result[name] === undefined || version < result[name]) {
      result[name] = version;
      hasAny = true;
    }
  }
  return hasAny ? result : undefined;
}

export function defaultTargetsFromEsVersion(
  esVersion: number,
): binding.RawLightningCssBrowsers | undefined {
  if (esVersion < 2016) {
    return undefined;
  }
  const capped = esVersion > 2024 ? 2024 : esVersion;
  const browserTargets = ES_VERSION_TARGETS[capped];
  return browserTargets ? encodeTargets(browserTargets) : undefined;
}
