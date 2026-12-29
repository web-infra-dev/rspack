import { rspack } from '@rspack/core';
import { closeCompiler, runCompiler } from '@rspack/test-tools/helper/lifecycle';

export default async function build(storage) {
  const compiler = rspack({
    context: import.meta.dirname,
    entry: './index.js',
    mode: 'production',
    cache: { type: 'persistent', storage, version: 'other' },
    infrastructureLogging: { level: 'none' },
  });
  const warnings = [];
  compiler.hooks.shouldEmit.tap('CacheLock', () => false);
  compiler.hooks.infrastructureLog.tap('CacheLock', (name, type, args) => {
    if (type === 'warn' && name.startsWith('rspack.cache')) {
      warnings.push(`[${name}] ${args.join(' ')}`);
    }
  });

  const reusedCode = [];
  try {
    for (let i = 0; i < 2; i++) {
      const stats = await runCompiler(compiler);
      if (stats.hasErrors()) throw new Error(stats.toString('errors-only'));
      const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
      reusedCode.push(cacheInfo['|Compilation/codeGeneration'].reused);
    }
  } finally {
    await closeCompiler(compiler);
  }
  return { warnings: warnings.sort(), reusedCode };
}
