import assert from 'node:assert/strict';
import path from 'node:path';

export const moduleGraphUnavailable =
  'ModuleGraph is not available during module graph building phase';

export function assertPluginStack(error, method, caller, filename) {
  assert(error instanceof Error);
  const lines = error.stack.split('\n');
  const apiFrame = lines.findIndex((line) =>
    line.startsWith(`    at ${method} (`),
  );
  const pluginFrame = lines.findIndex(
    (line) =>
      line.includes(caller) &&
      line.includes(path.basename(filename) + ':') &&
      /^\s+at .*:\d+:\d+\)$/.test(line),
  );
  assert(apiFrame > 0 && pluginFrame > apiFrame, error.stack);
}
