import { rspack } from '@rspack/core';
import {
  closeCompiler,
  runCompiler,
} from '@rspack/test-tools/helper/lifecycle';

export default async function build(options, rebuild) {
  const compiler = rspack(options);
  const warnings = [];
  compiler.hooks.infrastructureLog.tap('CacheLockTest', (name, type, args) => {
    if (name.startsWith('rspack.cache') && type === 'warn') {
      warnings.push(args[0]);
    }
  });
  const run = async () => {
    const stats = await runCompiler(compiler);
    if (stats.hasErrors()) throw new Error(stats.toString('errors-only'));
    return stats.toJson({ all: false, cacheInfo: true }).cacheInfo;
  };
  try {
    const first = await run();
    const result = { warnings, reused: first['|Compilation/modules'].reused };
    if (rebuild) {
      const second = await run();
      result.reusedCode = second['|Compilation/codeGeneration'].reused;
    }
    return result;
  } finally {
    await closeCompiler(compiler);
  }
}
