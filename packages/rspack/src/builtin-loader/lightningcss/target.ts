import type binding from '@rspack/binding';
import {
  encodeVersion,
  sharesVersionsWithAndroid,
} from '../../util/targetsVersion';
import type { Targets } from './index';

export function encodeTargets(
  targets: Targets,
): binding.RawLightningCssBrowsers {
  return Object.fromEntries(
    Object.entries(targets).map(([k, v]) => [k, encodeVersion(v)]),
  );
}

export function defaultTargetsFromRspackTargets(
  targets: Record<string, string>,
): binding.RawLightningCssBrowsers {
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
  for (const [k, v] of Object.entries(targets)) {
    const remap = REMAP[k];
    if (remap === null) continue;
    const name = remap || k;
    const version = encodeVersion(v);
    if (version === null) continue;
    const previous = result[name];
    if (
      previous !== undefined &&
      sharesVersionsWithAndroid(name) &&
      previous <= version
    ) {
      continue;
    }
    result[name] = version;
  }
  return result;
}
