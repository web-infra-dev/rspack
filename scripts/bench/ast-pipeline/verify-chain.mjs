// Exercise real compilation, including processAssets. Require evidence of the
// selected backend even when the text backend would emit equivalent code.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { runInNewContext } from 'node:vm';
import {
  Compilation,
  DefinePlugin,
  experiments,
  rspack,
  sources,
} from '../../../packages/rspack/dist/index.js';

const root = mkdtempSync(join(resolve(process.argv[2]), 'chain-'));
const trace = join(root, 'trace.jsonl');
const graph = {
  'lib.js': `
    export let value = 41;
    export function add(x) { value += x; return value; }
    export function receiver() { return this; }
    export default value;
    globalThis.order = ['lib'];
  `,
  'barrel.js': `
    export {add as inc, value, default, receiver} from './lib.js';
    globalThis.order.push('barrel');
  `,
  'index.js': `
    import original, {value as answer, inc, receiver} from './barrel.js';
    const value = 10;
    const read = value => answer + value;
    inc(1);
    globalThis.order.push('index');
    globalThis.result = [original, answer, read(3), value, {answer},
      receiver() === undefined, FLAG, '😀', globalThis.order];
  `,
};
const cycle = {
  'index.js': `
    import {read} from './lib.js';
    export let a = 1;
    a++;
    globalThis.result = read();
  `,
  'lib.js': `
    import {a} from './index.js';
    export function read() { return a; }
  `,
};
const tdz = {
  'index.js': `
    import {b} from './lib.js';
    export const a = b + 1;
    globalThis.result = a;
  `,
  'lib.js': `
    import {a} from './index.js';
    export const b = a + 1;
  `,
};
const single = {
  'index.js': `
    export const unused = /* @__PURE__ */ neverCalled();
    if (FLAG) globalThis.result = this === undefined;
    else { globalThis.result = false; }
  `,
};

async function build(files, minimize, plugin, overrides = {}) {
  const context = mkdtempSync(join(root, 'case-'));
  for (const [name, code] of Object.entries(files))
    writeFileSync(join(context, name), code);
  const compiler = rspack({
    context,
    mode: 'production',
    devtool: false,
    cache: false,
    incremental: false,
    entry: './index.js',
    output: { path: join(context, 'dist'), filename: 'main.js' },
    optimization: {
      concatenateModules: true,
      sideEffects: false,
      splitChunks: false,
      minimize,
    },
    plugins: [new DefinePlugin({ FLAG: 'true' }), ...(plugin ? [plugin] : [])],
    ...overrides,
  });
  try {
    const stats = await new Promise((resolve, reject) =>
      compiler.run((error, stats) => (error ? reject(error) : resolve(stats))),
    );
    if (stats.hasErrors())
      throw Error(stats.toString({ all: false, errors: true }));
    return readFileSync(join(context, 'dist/main.js'), 'utf8');
  } finally {
    await new Promise((resolve, reject) =>
      compiler.close((error) => (error ? reject(error) : resolve())),
    );
  }
}

function execute(code) {
  const sandbox = {};
  runInNewContext(code, sandbox, { timeout: 2000 });
  return JSON.parse(JSON.stringify(sandbox.result));
}

const reads = [];
function inspect(replace) {
  return {
    apply(compiler) {
      compiler.hooks.compilation.tap('Inspect', (compilation) => {
        compilation.hooks.processAssets.tap(
          {
            name: 'Inspect',
            stage: Compilation.PROCESS_ASSETS_STAGE_OPTIMIZE_SIZE - 1,
          },
          () => {
            const { source } = compilation.getAsset('main.js');
            assert.equal(source.size(), source.buffer().length);
            assert.equal(
              source.source().toString(),
              source.buffer().toString(),
            );
            assert.equal(source.map(), null);
            reads.push({ source, text: source.source().toString() });
            if (!replace) return;
            compilation.updateAsset(
              'main.js',
              new sources.RawSource('globalThis.result = 99;'),
            );
          },
        );
      });
    },
  };
}

delete process.env.RSPACK_AST_CODEGEN;
delete process.env.RSPACK_AST_BENCH;
delete process.env.RSPACK_AST_BUDGET_BYTES;
const expected = [
  41,
  42,
  45,
  10,
  { answer: 42 },
  true,
  true,
  '😀',
  ['lib', 'barrel', 'index'],
];
assert.deepEqual(execute(await build(graph, false)), expected);

process.env.RSPACK_AST_CODEGEN = 'strict';
await experiments.globalTrace.register('off,rspack_ast=info', 'logger', trace);
try {
  for (const minimize of [false, true]) {
    assert.deepEqual(execute(await build(graph, minimize)), expected);
    assert.equal(execute(await build(single, minimize)), true);
    assert.equal(execute(await build(cycle, minimize)), 2);
    const code = await build(tdz, minimize);
    assert.throws(() => execute(code), { name: 'ReferenceError' });
  }
  // A read materializes the original IIFE once and keeps AST minification.
  assert.deepEqual(execute(await build(graph, true, inspect(false))), expected);
  assert.equal(reads.length, 1);
} finally {
  await experiments.globalTrace.cleanup();
}
const rows = readFileSync(trace, 'utf8').trim().split('\n').map(JSON.parse);
for (const [name, expected] of Object.entries({
  'module.parse': 19,
  'module.scan': 19,
  'module.semantic': 19,
  'module.freeze': 19,
  'module.thaw': 19,
  'ast.link': 9,
  'ast.freeze': 5,
  'ast.print': 5,
  'ast.minify': 5,
  'next.print': 5,
  'next.semantic': 5,
  'scope.parse': 0,
  'next.parse': 0,
  'minify.parse': 0,
})) {
  assert.equal(
    rows.filter(
      (row) => row.fields.message === 'close' && row.span?.name === name,
    ).length,
    expected,
    name,
  );
}

// An earlier read must not cause the minimizer to use stale AST content
// after a plugin replaces the asset. Retained JS snapshots must stay stable.
assert.equal(execute(await build(graph, true, inspect(true))), 99);
assert.equal(reads.length, 2);
for (const { source, text } of reads) {
  assert.equal(source.source().toString(), text);
  assert.deepEqual(execute(text), expected);
}
for (const [files, reason] of [
  [{ 'index.js': '/*! @license keep */ export default 1;' }, /license/],
  [
    {
      'index.js':
        "export const load = () => import('./lib.js'); globalThis.load = load;",
      'lib.js': 'export default 1;',
    },
    /dynamic|static ESM|single entry/,
  ],
  [
    { ...graph, 'index.js': "import {value} from './lib.js'; value = 4;" },
    /write to import/,
  ],
  [{ 'index.js': 'export const a = eval("2");' }, /eval/],
]) {
  await assert.rejects(build(files, false), reason);
}
await assert.rejects(
  build(graph, false, null, { devtool: 'source-map' }),
  /devtool/,
);
process.env.RSPACK_AST_BUDGET_BYTES = '0';
await assert.rejects(build(graph, false), /budget/);
console.log(
  'Verified static ESM, direct minification, replacement and diagnostics in',
  root,
);
