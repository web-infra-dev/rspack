// Verify the selected backend as well as the emitted code. A silent fallback
// would otherwise let the experimental build pass every compatibility test.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { SourceMap } from 'node:module';
import { join, resolve } from 'node:path';
import { runInNewContext } from 'node:vm';
import {
  experiments,
  rspack,
  SwcJsMinimizerRspackPlugin,
} from '../../../packages/rspack/dist/index.js';

assert.equal(process.env.RSPACK_AST_BENCH, 'next');
const base = mkdtempSync(join(resolve(process.argv[2]), 'verify-'));
const trace = join(base, 'trace.jsonl');

async function verify(name, body, options, expected) {
  writeFileSync(join(base, name + '.js'), '/*! @license probe */\n' + body);
  const dir = join(base, name);
  const compiler = rspack({
    context: base,
    mode: 'production',
    cache: false,
    devtool: 'source-map',
    entry: './' + name + '.js',
    target: 'node',
    output: { path: dir, filename: 'main.js' },
    optimization: {
      minimize: true,
      minimizer: [
        new SwcJsMinimizerRspackPlugin({
          extractComments: true,
          minimizerOptions: options,
        }),
      ],
    },
  });
  try {
    const stats = await new Promise((ok, fail) =>
      compiler.run((error, stats) => (error ? fail(error) : ok(stats))),
    );
    if (stats.hasErrors())
      throw Error(stats.toString({ all: false, errors: true }));
  } finally {
    await new Promise((ok, fail) =>
      compiler.close((error) => (error ? fail(error) : ok())),
    );
  }

  const read = (suffix) => readFileSync(join(dir, 'main.js' + suffix), 'utf8');
  const code = read('');
  const sandbox = {};
  runInNewContext(code, sandbox);
  assert.equal(sandbox.result, expected, name);
  assert.match(read('.LICENSE.txt'), /@license probe/);
  const map = JSON.parse(read('.map'));
  assert(!map.sources.includes('rspack-ast-input.js'));
  const offset = code.indexOf('globalThis');
  assert(offset >= 0);
  const prefix = code.slice(0, offset).split('\n');
  const entry = new SourceMap(map).findEntry(
    prefix.length - 1,
    prefix.at(-1).length,
  );
  assert(entry.originalSource.endsWith('/' + name + '.js'), name);
  assert.equal(entry.originalLine, 1);
}

await experiments.globalTrace.register('off,rspack_ast=info', 'logger', trace);
try {
  await verify('next', 'globalThis.result = "🌍变量";', {}, '🌍变量');
  await verify(
    'private',
    'class Box { #value = 3; get() { return this.#value; } } globalThis.result = new Box().get();',
    {},
    3,
  );
  await verify(
    'shadowed',
    'function discard() { throw Error(); } let n = 0; discard(n++); globalThis.result = n;',
    { compress: { pure_funcs: ['discard'] } },
    1,
  );
  await verify(
    'custom',
    'globalThis.result = 4;',
    { format: { comments: 'all' } },
    4,
  );
} finally {
  await experiments.globalTrace.cleanup();
}
const rows = readFileSync(trace, 'utf8').trim().split('\n').map(JSON.parse);
for (const [name, expected] of Object.entries({
  'next.parse': 3,
  'next.print': 1,
  'next.map': 1,
  'fallback.private': 1,
  'fallback.bound_pure_func': 1,
  'minify.parse': 3,
})) {
  const count = rows.filter(
    ({ fields, span }) =>
      fields.message === name ||
      (fields.message === 'close' && span?.name === name),
  ).length;
  assert.equal(count, expected, name);
}
console.log('Verified Next output and three Classic fallbacks in', base);
