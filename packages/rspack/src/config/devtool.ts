import type { DevToolEntry, DevToolValue } from './types';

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
