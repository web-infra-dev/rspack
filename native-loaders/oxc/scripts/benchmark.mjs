// Run from an installed fixture containing @rspack/native-oxc-loader and oxc-transform@0.160.0.
// Each child owns one cold compiler and then changes one module in watch mode.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const require = createRequire(join(process.cwd(), 'package.json'));
const count = Number(process.env.MODULES ?? 512);
const routes = ['native', 'js', 'worker'];
const [dir, route, maps] = process.argv.slice(2);
const source = (i) =>
  `export function value(input: { n?: number } = {}) { return input.n ?? ${i}; }\n`;

if (!dir) {
  assert.equal(require('oxc-transform/package.json').version, '0.160.0');
  const fixture = mkdtempSync(join(tmpdir(), 'rspack-native-bench-'));
  try {
    for (let i = 0; i < count; i++)
      writeFileSync(join(fixture, i + '.ts'), source(i));
    writeFileSync(
      join(fixture, 'index.js'),
      Array.from(
        { length: count },
        (_, i) => `export {value as v${i}} from './${i}.ts';`,
      ).join('\n'),
    );
    writeFileSync(
      join(fixture, 'loader.cjs'),
      `
const {transformSync} = require(${JSON.stringify(require.resolve('oxc-transform'))});
module.exports = function(source) {
  const result = transformSync(this.resourcePath, source, {...this.getOptions(), sourcemap: this.sourceMap});
  if (result.errors.length) throw new Error(result.errors.map(e => e.message).join('\\n'));
  this.callback(null, result.code, result.map);
};`,
    );
    const signatures = new Map();
    for (let round = 0; round < Number(process.env.ROUNDS ?? 3); round++) {
      for (const maps of ['off', 'on']) {
        for (let i = 0; i < routes.length; i++) {
          const route = routes[(i + round) % routes.length];
          writeFileSync(join(fixture, '0.ts'), source(0));
          const output = execFileSync(
            process.execPath,
            [fileURLToPath(import.meta.url), fixture, route, maps],
            {
              env: {
                ...process.env,
                RAYON_NUM_THREADS: '4',
                TOKIO_WORKER_THREADS: '4',
                UV_THREADPOOL_SIZE: '4',
              },
              encoding: 'utf8',
              timeout: 120000,
            },
          );
          const result = JSON.parse(output.trim());
          if (signatures.has(maps))
            assert.deepEqual(result.signatures, signatures.get(maps));
          signatures.set(maps, result.signatures);
          console.log(
            JSON.stringify({
              round,
              route,
              maps,
              coldMs: result.coldMs,
              watchMs: result.watchMs,
            }),
          );
        }
      }
    }
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
} else {
  const { rspack, setGlobalOptions } = require(
    resolve(process.env.RSPACK_CORE),
  );
  setGlobalOptions({ workerPool: { maxWorkers: 4 } });
  const loader =
    route === 'native'
      ? 'native:' + require('@rspack/native-oxc-loader')
      : join(dir, 'loader.cjs');
  const compiler = rspack({
    context: dir,
    entry: './index.js',
    mode: 'none',
    cache: false,
    target: 'node',
    devtool: maps === 'on' ? 'source-map' : false,
    watchOptions: { aggregateTimeout: 0 },
    output: {
      path: join(dir, 'dist'),
      filename: 'main.cjs',
      library: { type: 'commonjs2' },
    },
    optimization: {
      moduleIds: 'named',
      minimize: false,
      concatenateModules: false,
    },
    module: {
      rules: [
        {
          test: /\.ts$/,
          use: [
            {
              loader,
              options: { target: 'es2020' },
              parallel: route === 'worker',
            },
          ],
        },
      ],
    },
  });
  const signatures = [];
  let coldMs;
  let start = performance.now();
  const watching = compiler.watch({}, (err, stats) => {
    const elapsed = performance.now() - start;
    if (err || stats.hasErrors())
      throw err ?? Error(stats.toString({ all: false, errors: true }));
    const output = join(dir, 'dist/main.cjs');
    delete require.cache[require.resolve(output)];
    const values = require(output);
    assert.equal(values.v0(), coldMs === undefined ? 0 : 999);
    const hash = createHash('sha256');
    for (let i = 0; i < count; i++)
      hash.update(JSON.stringify(values['v' + i]()) + ',');
    // Named module IDs contain loader paths. Compare the emitted transformed module sources
    // and their mappings separately from bundle IDs.
    const modules = [...stats.compilation.modules]
      .filter((m) => m.resource?.endsWith('.ts'))
      .sort((a, b) => a.resource.localeCompare(b.resource));
    assert.equal(modules.length, count);
    for (const mod of modules) {
      const src = mod.originalSource();
      hash.update(src.source());
      if (maps === 'on') {
        const map = src.map();
        assert.ok(map?.mappings);
        hash.update(
          JSON.stringify([
            map.sources,
            map.names,
            map.mappings,
            map.sourcesContent,
          ]),
        );
      }
    }
    signatures.push(hash.digest('hex'));
    if (coldMs === undefined) {
      coldMs = elapsed;
      setTimeout(() => {
        start = performance.now();
        writeFileSync(join(dir, '0.ts'), source(999));
      }, 50);
    } else {
      watching.close((err) => {
        if (err) throw err;
        compiler.close((err) => {
          if (err) throw err;
          console.log(JSON.stringify({ coldMs, watchMs: elapsed, signatures }));
        });
      });
    }
  });
}
