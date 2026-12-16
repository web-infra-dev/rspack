// A closed, deterministic graph for comparing the text and AST linkers using
// the same binding and, in production, the same SWC Next optimizer.
import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { runInNewContext } from 'node:vm';
import { brotliCompressSync, gzipSync } from 'node:zlib';
import { experiments, rspack } from '../../../packages/rspack/dist/index.js';

const [base, mode, backend, target, profile] = process.argv.slice(2);
const context = resolve(base);
const ids = Array.from({ length: 512 }, (_, i) => i);
const steps = Array.from({ length: 12 }, (_, i) => i);
if (mode === 'generate') {
  mkdirSync(context);
  for (const id of ids) {
    const body = steps
      .map((n) => `value = (value * 33 + ${id + n}) | 0;`)
      .join('\n');
    writeFileSync(
      join(context, id + '.js'),
      `export function run(value) {\n${body}\nreturn value;\n}\n`,
    );
  }
  const imports = ids.map((i) => `import {run as run${i}} from './${i}.js';`);
  const names = ids.map((i) => 'run' + i);
  writeFileSync(
    join(context, 'index.js'),
    imports.join('\n') + `\nglobalThis.result = [${names}].map(fn => fn(17));`,
  );
  process.exit(0);
}

assert(['text', 'ast'].includes(backend));
assert(['development', 'production'].includes(mode));
process.env.RSPACK_AST_BENCH = 'next';
if (backend === 'ast') process.env.RSPACK_AST_CODEGEN = 'strict';
else delete process.env.RSPACK_AST_CODEGEN;
const path = resolve(target);
if (profile === 'trace') {
  mkdirSync(path, { recursive: true });
  await experiments.globalTrace.register(
    'off,rspack_ast=info',
    'logger',
    join(path, 'trace.jsonl'),
  );
}
const compiler = rspack({
  mode,
  context,
  devtool: false,
  cache: false,
  incremental: false,
  entry: './index.js',
  output: { path, filename: 'main.js' },
  optimization: {
    concatenateModules: true,
    sideEffects: false,
    splitChunks: false,
    minimize: mode === 'production',
  },
});
try {
  const start = performance.now();
  const stats = await new Promise((resolve, reject) =>
    compiler.run((error, stats) => (error ? reject(error) : resolve(stats))),
  );
  const ms = performance.now() - start;
  const { maxRSS } = process.resourceUsage();
  const { heapUsed } = process.memoryUsage();
  if (stats.hasErrors())
    throw Error(stats.toString({ all: false, errors: true }).slice(0, 1500));
  const code = readFileSync(join(path, 'main.js'));
  const sandbox = {};
  runInNewContext(code.toString(), sandbox, { timeout: 3000 });
  assert.deepEqual(
    Array.from(sandbox.result),
    ids.map((i) => steps.reduce((v, n) => (v * 33 + i + n) | 0, 17)),
  );
  console.log(
    JSON.stringify({
      backend,
      mode,
      ms,
      maxRSS,
      heapUsed,
      bytes: code.length,
      gzip: gzipSync(code, { level: 9 }).length,
      brotli: brotliCompressSync(code).length,
    }),
  );
} finally {
  await new Promise((ok, fail) => compiler.close((e) => (e ? fail(e) : ok())));
  if (profile === 'trace') await experiments.globalTrace.cleanup();
}
