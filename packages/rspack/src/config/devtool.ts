import type { DevTool, DevToolEntry, DevToolValue } from './types';

// webpack exposes a single devtool value to generators in compatibility mode.
export function getDevtoolForGenerators(
  devtool: DevTool | undefined,
  futureDefaults: boolean,
): string | undefined {
  if (Array.isArray(devtool) && !futureDefaults) {
    const entries = devtool;
    devtool = (
      entries.find((entry) => entry.type === 'all') ??
      entries.find((entry) => entry.type === 'javascript') ??
      entries.find((entry) => entry.type === 'css')
    )?.use;
  }
  return typeof devtool === 'string' ? devtool : undefined;
}

export function isEvalDevtool(devtool: DevToolValue): boolean {
  return devtool === 'eval' || (!!devtool && devtool.startsWith('eval-'));
}

export function resolveDevtoolByAssetType(entries: readonly DevToolEntry[]): {
  javascript: DevToolValue;
  css: DevToolValue;
} {
  let javascript: DevToolValue = false;
  let css: DevToolValue = false;

  for (const { type, use } of entries) {
    if (type === 'all' || type === 'javascript') {
      javascript = use;
    }
    if ((type === 'all' || type === 'css') && !isEvalDevtool(use)) {
      css = use;
    }
  }

  return { javascript, css };
}

export function resolveDevtoolEntries(
  entries: readonly DevToolEntry[],
): DevToolEntry[] {
  const { javascript, css } = resolveDevtoolByAssetType(entries);
  return javascript === css
    ? [{ type: 'all', use: javascript }]
    : [
        { type: 'javascript', use: javascript },
        { type: 'css', use: css },
      ];
}
