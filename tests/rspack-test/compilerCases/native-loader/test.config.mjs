import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import {
  mkdtempSync,
  mkdirSync,
  copyFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { rspack } from '@rspack/core';

const require = createRequire(import.meta.url);
const sdkSource = new URL(
  '../../../../crates/rspack_native_loader_sdk/src/lib.rs',
  import.meta.url,
);
const packagePath = process.env.RSPACK_NATIVE_OXC_PACKAGE;
const base = (dir, use) => ({
  context: dir,
  mode: 'development',
  target: 'node',
  entry: './index.tsx',
  devtool: 'source-map',
  cache: false,
  output: {
    path: join(dir, 'out'),
    filename: 'main.cjs',
    library: { type: 'commonjs2' },
  },
  optimization: { minimize: false, concatenateModules: false },
  module: { rules: [{ test: /\.tsx$/, use }] },
  externals: {
    'react/jsx-dev-runtime': 'var ({jsxDEV: () => "dev"})',
    'react/jsx-runtime': 'var ({jsx: () => "prod"})',
  },
});

async function run(compiler) {
  const stats = await promisify(compiler.run.bind(compiler))();
  if (stats.hasErrors())
    throw Error(stats.toString({ all: false, errors: true }));
  return stats.toJson({ all: false, cacheInfo: true }).cacheInfo;
}

async function compile(options) {
  const compiler = rspack(options);
  try {
    return await run(compiler);
  } finally {
    await promisify(compiler.close.bind(compiler))();
  }
}

function output(dir) {
  const file = join(dir, 'out/main.cjs');
  delete require.cache[require.resolve(file)];
  return require(file);
}

function fixture(name, callback) {
  return {
    name,
    description: name.replaceAll('-', ' '),
    skip: !packagePath,
    async run() {
      const dir = mkdtempSync(join(tmpdir(), 'rspack-native-'));
      try {
        await callback(dir, require(packagePath));
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    },
  };
}

export default [
  fixture('mixed-chain-and-options', async (dir, lib) => {
    writeFileSync(
      join(dir, 'index.tsx'),
      'import { n } from "./other.tsx";\nexport const result = "ORIGINAL_TOKEN";\nexport const node = <div>{n}</div>;',
    );
    writeFileSync(join(dir, 'other.tsx'), 'export const n: number = 42;');
    for (const mode of ['development', 'production']) {
      const opts = base(dir, []);
      opts.mode = mode;
      opts.module.rules = [
        {
          test: /index\.tsx$/,
          use: [
            join(import.meta.dirname, 'check-map.cjs'),
            { loader: 'native:' + lib, options: { lang: 'tsx' } },
            join(import.meta.dirname, 'prepend.cjs'),
          ],
        },
        {
          test: /other\.tsx$/,
          use: [
            {
              loader: 'native:' + lib,
              options: { lang: 'ts', target: 'es2020' },
            },
          ],
        },
      ];
      await compile(opts);
      assert.equal(output(dir).node, mode === 'development' ? 'dev' : 'prod');
      assert.equal(output(dir).result, 'ORIGINAL_TOKEN');
    }
    writeFileSync(join(dir, 'index.tsx'), 'const é: number = ;');
    await assert.rejects(
      compile(base(dir, ['native:' + lib])),
      /Unexpected token|Expected/,
    );
  }),
  fixture('changed-upstream-map', async (dir, lib) => {
    writeFileSync(join(dir, 'index.tsx'), 'export const value: number = 1;');
    const capture = join(dir, 'map-name.cjs');
    writeFileSync(
      capture,
      'module.exports = function (_, map) { return "export const original = " + JSON.stringify(map.sources[0]); };',
    );
    for (const original of ['first.tsx', 'second.tsx']) {
      const opts = base(dir, [
        capture,
        { loader: 'native:' + lib, cache: true },
        {
          loader: join(import.meta.dirname, 'prepend.cjs'),
          options: { original },
        },
      ]);
      opts.cache = {
        type: 'persistent',
        storage: { type: 'filesystem', directory: join(dir, 'cache') },
      };
      opts.experiments = {
        newCache: {
          loader: true,
          module: false,
          devtool: false,
          codeGeneration: false,
          minimize: false,
        },
      };
      await compile(opts);
      assert.equal(output(dir).original, original);
    }
  }),
  fixture('binary-identity-and-cache', async (dir, lib) => {
    const path = join(dir, basename(lib));
    copyFileSync(lib, path);
    writeFileSync(join(dir, 'index.tsx'), 'export const n: number = 42;');
    const opts = base(dir, [
      { loader: 'native:./' + basename(lib), options: {}, cache: true },
    ]);
    opts.cache = {
      type: 'persistent',
      storage: { type: 'filesystem', directory: join(dir, 'cache') },
    };
    opts.experiments = {
      newCache: {
        loader: true,
        module: false,
        devtool: false,
        codeGeneration: false,
        minimize: false,
      },
    };
    const cache = (info) =>
      Object.entries(info).find(([key]) => key.endsWith('|loader'))?.[1];
    assert.equal(cache(await compile(opts)).misses, 1);
    assert.equal(cache(await compile(opts)).hits, 1);
    const compiler = rspack(opts);
    try {
      await run(compiler);
      // Use an incompatible library at the same basename in a different context.
      const other = join(dir, 'other');
      mkdirSync(other);
      const bad = join(other, basename(lib));
      execFileSync('rustc', [
        '--edition=2024',
        '--crate-type=cdylib',
        join(import.meta.dirname, 'wrong-abi.rs'),
        '-o',
        bad,
      ]);
      writeFileSync(join(other, 'index.tsx'), 'export default 1');
      await assert.rejects(
        compile({ ...opts, context: other }),
        /Incompatible native loader ABI/,
      );
      const sdk = join(other, 'librspack_native_loader_sdk.rlib');
      execFileSync('rustc', [
        '--edition=2024',
        '--crate-type=rlib',
        '--crate-name=rspack_native_loader_sdk',
        fileURLToPath(sdkSource),
        '-o',
        sdk,
      ]);
      const replacement = join(dir, 'replacement-' + basename(lib));
      execFileSync('rustc', [
        '--edition=2024',
        '--crate-type=cdylib',
        '--extern',
        'rspack_native_loader_sdk=' + sdk,
        join(import.meta.dirname, 'replacement.rs'),
        '-o',
        replacement,
      ]);
      // Resolve the same inline request from two issuers in one compilation.
      copyFileSync(replacement, bad);
      const inline = '!!native:./' + basename(lib) + '!./index.tsx';
      writeFileSync(
        join(other, 'entry.js'),
        `export { n } from ${JSON.stringify(inline)};`,
      );
      writeFileSync(
        join(dir, 'contexts.js'),
        `export { n as first } from ${JSON.stringify(inline)};
         export { n as second } from './other/entry.js';`,
      );
      await compile({ ...base(dir, []), entry: './contexts.js' });
      const { first, second } = output(dir);
      assert.deepEqual([first, second], [42, 77]);

      let watching;
      try {
        const rebuild = new Promise((resolve, reject) => {
          let replaced = false;
          watching = compiler.watch({ aggregateTimeout: 5 }, (error, stats) => {
            if (error) return reject(error);
            if (stats.hasErrors())
              return reject(
                Error(stats.toString({ all: false, errors: true })),
              );
            if (replaced) return resolve();
            replaced = true;
            setTimeout(() => copyFileSync(replacement, path), 50);
          });
        });
        await assert.rejects(rebuild, /Restart the compiler/);
      } finally {
        if (watching) await promisify(watching.close.bind(watching))();
      }
      // A fresh compiler must resolve the new image even if the previous result is on disk.
      assert.equal(cache(await compile(opts)).misses, 1);
      assert.equal(output(dir).n, 77);
      assert.equal(cache(await compile(opts)).hits, 1);
    } finally {
      await promisify(compiler.close.bind(compiler))();
    }
  }),
];
