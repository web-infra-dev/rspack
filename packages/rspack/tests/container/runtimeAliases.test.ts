import {
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { type Compiler, container, rspack } from '@rspack/core';
import { afterEach, beforeEach, describe, expect, it } from 'rstack/test';

let directory: string;
let compiler: Compiler | undefined;

beforeEach(() => {
  directory = realpathSync(mkdtempSync(join(tmpdir(), 'rspack-mf-alias-')));
});

afterEach(async () => {
  if (compiler) await promisify(compiler.close.bind(compiler))();
  compiler = undefined;
  rmSync(directory, { recursive: true, force: true });
});

function createCompiler(
  interop: boolean,
  aliases: Record<string, string> = {},
) {
  for (const name of ['runtime-tools', 'webpack-bundler-runtime', 'runtime']) {
    const root = join(directory, 'node_modules', '@module-federation', name);
    mkdirSync(root, { recursive: true });
    writeFileSync(
      join(root, 'package.json'),
      JSON.stringify({
        name: `@module-federation/${name}`,
        type: 'module',
        exports: {
          '.': './index.cjs',
          './bundler': './bundler.js',
          './package.json': './package.json',
          './instance': './instance.js',
          ...(interop ? { './bundler-interop': './interop.js' } : {}),
        },
      }),
    );
    for (const file of [
      'index.cjs',
      'bundler.js',
      'interop.js',
      'instance.js',
    ]) {
      writeFileSync(join(root, file), '');
    }
  }
  compiler = rspack({
    context: directory,
    resolve: { alias: aliases },
    plugins: [new container.ModuleFederationPlugin({ name: 'alias-test' })],
  });
  return compiler;
}

it('retains the historical runtime alias without the interop entry', () => {
  const compiler = createCompiler(false);
  expect(
    compiler.options.resolve.alias['@module-federation/runtime-tools'],
  ).toBe(
    join(directory, 'node_modules/@module-federation/runtime-tools/index.cjs'),
  );
  expect(compiler.options.resolve.alias['@module-federation/runtime']).toBe(
    join(directory, 'node_modules/@module-federation/runtime/index.cjs'),
  );
  expect(
    compiler.options.resolve.alias['@module-federation/runtime$'],
  ).toBeUndefined();
});

it('limits the interop alias to the root and preserves public subpaths', async () => {
  const compiler = createCompiler(true);
  expect(
    compiler.options.resolve.alias['@module-federation/runtime-tools'],
  ).toBe(
    join(directory, 'node_modules/@module-federation/runtime-tools/bundler.js'),
  );
  expect(compiler.options.resolve.alias['@module-federation/runtime$']).toBe(
    join(directory, 'node_modules/@module-federation/runtime/interop.js'),
  );
  expect(
    compiler.options.resolve.alias['@module-federation/runtime'],
  ).toBeUndefined();
  const resolved = await new Promise((resolve, reject) => {
    compiler.resolverFactory
      .get('normal')
      .resolve(
        {},
        directory,
        '@module-federation/runtime/instance',
        {},
        (error, result) => (error ? reject(error) : resolve(result)),
      );
  });
  expect(resolved).toBe(
    join(directory, 'node_modules/@module-federation/runtime/instance.js'),
  );
});

describe.each([false, true])(
  'user runtime alias with interop=%s',
  (interop) => {
    it.each(['@module-federation/runtime', '@module-federation/runtime$'])(
      'preserves the user alias %s without adding a competing root alias',
      (key) => {
        const custom = join(directory, 'custom-runtime.js');
        const compiler = createCompiler(interop, { [key]: custom });
        const aliases = compiler.options.resolve.alias;
        expect(aliases[key]).toBe(custom);
        const other =
          key === '@module-federation/runtime'
            ? '@module-federation/runtime$'
            : '@module-federation/runtime';
        expect(aliases[other]).toBeUndefined();
      },
    );
  },
);
