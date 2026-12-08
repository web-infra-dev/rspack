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

export function getSourceMapModuleOptions(
  entries: readonly DevToolEntry[],
  sourceMapFilename: string | undefined,
) {
  let module = false;
  let columns = false;
  let noSources = false;
  let inline = false;

  for (const { type, use } of entries) {
    if (!use || !use.includes('source-map')) {
      continue;
    }

    const cheap = use.includes('cheap');
    module ||= !cheap || use.includes('module');
    columns ||= !cheap;

    // Only the CSS generator uses these flags to embed maps in CSS text.
    if (type === 'css') {
      inline = use.includes('inline') || sourceMapFilename === undefined;
      noSources = use.includes('nosources');
    }
  }

  return { module, columns, noSources, inline };
}
