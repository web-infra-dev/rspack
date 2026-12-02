import {
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'rstack/test';
import { resolveRuntimeEntry } from '../../src/container/resolveRuntimeEntry';

const name = '@module-federation/runtime-tools';
const runtimeName = '@module-federation/runtime';
const resolvePath = (request: string, from: string) =>
  resolveRuntimeEntry(request, from).path;
let directory: string;

beforeEach(() => {
  directory = realpathSync(mkdtempSync(join(tmpdir(), 'rspack-mf-entry-')));
});

afterEach(() => rmSync(directory, { recursive: true, force: true }));

function packageAt(
  root: string,
  exports: Record<string, unknown> | undefined,
  files: string[] = [],
  packageName = name,
) {
  const packageRoot = join(root, 'node_modules', packageName);
  mkdirSync(packageRoot, { recursive: true });
  writeFileSync(
    join(packageRoot, 'package.json'),
    JSON.stringify({
      name: packageName,
      main: './index.cjs',
      type: 'module',
      exports,
    }),
  );
  for (const file of ['index.cjs', ...files]) {
    const filename = join(packageRoot, file);
    mkdirSync(dirname(filename), { recursive: true });
    writeFileSync(filename, '');
  }
  return packageRoot;
}

const rootExports = {
  '.': { import: './dist/index.js', require: './index.cjs' },
  './package.json': './package.json',
};

describe('federation runtime entry resolution', () => {
  it('prefers the public bundler entry', () => {
    const root = packageAt(
      directory,
      { ...rootExports, './bundler': './bundler.js', './*': './*' },
      ['bundler.js', 'dist/index.js'],
    );
    expect(resolvePath(name, directory)).toBe(join(root, 'bundler.js'));
  });

  it('supports the exported ESM entry of an older package', () => {
    const root = packageAt(directory, { ...rootExports, './*': './*' }, [
      'dist/index.js',
    ]);
    expect(resolvePath(name, directory)).toBe(join(root, 'dist/index.js'));
  });

  it('preserves require conditions on public bundler entries', () => {
    const root = packageAt(
      directory,
      {
        ...rootExports,
        './bundler': { import: './bundler.js', require: './bundler.cjs' },
      },
      ['bundler.js', 'bundler.cjs'],
    );
    expect(resolvePath(name, directory)).toBe(join(root, 'bundler.cjs'));
  });

  it('preserves a CommonJS-only package', () => {
    const root = packageAt(directory, rootExports);
    expect(resolvePath(name, directory)).toBe(join(root, 'index.cjs'));
  });

  it('preserves a package that does not expose its package metadata', () => {
    const root = packageAt(
      directory,
      { '.': './index.cjs', './bundler': './bundler.js' },
      ['bundler.js'],
    );
    expect(resolvePath(name, directory)).toBe(join(root, 'index.cjs'));
  });

  it('selects ESM from the nested implementation', () => {
    packageAt(directory, { ...rootExports, './bundler': './bundler.js' }, [
      'bundler.js',
    ]);
    const implementation = join(directory, 'custom');
    const root = packageAt(
      implementation,
      { ...rootExports, './bundler': './custom.mjs' },
      ['custom.mjs'],
    );
    expect(resolvePath(name, join(implementation, 'entry.cjs'))).toBe(
      join(root, 'custom.mjs'),
    );
  });

  it('does not borrow a missing ESM entry from another installation', () => {
    packageAt(directory, undefined, ['bundler.js', 'dist/index.js']);
    const implementation = join(directory, 'custom');
    const root = packageAt(implementation, undefined);
    expect(resolvePath(name, join(implementation, 'entry.cjs'))).toBe(
      join(root, 'index.cjs'),
    );
  });

  it('does not bypass an explicitly blocked ESM export', () => {
    const root = packageAt(
      directory,
      { ...rootExports, './bundler': null, './dist/index.js': null },
      ['bundler.js', 'dist/index.js'],
    );
    expect(resolvePath(name, directory)).toBe(join(root, 'index.cjs'));
  });

  it('reports a malformed optional export', () => {
    packageAt(directory, { ...rootExports, './bundler': '../outside.js' });
    expect(() => resolvePath(name, directory)).toThrow(
      /Invalid "exports" target/,
    );
  });

  it('preserves the missing runtime error', () => {
    const missing = '@module-federation/missing-runtime-fixture';
    expect(() => resolvePath(missing, directory)).toThrow(/Cannot find module/);
  });

  it('prefers the full runtime interop entry', () => {
    const root = packageAt(
      directory,
      {
        ...rootExports,
        './bundler-interop': './interop.js',
        './bundler': './bundler.js',
        './*': './*',
      },
      ['interop.js', 'bundler.js', 'dist/index.js'],
      runtimeName,
    );
    expect(resolvePath(runtimeName, directory)).toBe(join(root, 'interop.js'));
    expect(resolveRuntimeEntry(runtimeName, directory).publicSubpath).toBe(
      'bundler-interop',
    );
  });

  it('retains the runtime root when only named ESM exports are available', () => {
    const root = packageAt(
      directory,
      { ...rootExports, './bundler': './bundler.js', './*': './*' },
      ['bundler.js', 'dist/index.js'],
      runtimeName,
    );
    expect(resolvePath(runtimeName, directory)).toBe(join(root, 'index.cjs'));
  });

  it('preserves require conditions on a custom runtime interop entry', () => {
    const root = packageAt(
      directory,
      {
        ...rootExports,
        './bundler-interop': {
          import: './interop.js',
          require: './interop.cjs',
        },
      },
      ['interop.js', 'interop.cjs'],
      runtimeName,
    );
    expect(resolveRuntimeEntry(runtimeName, directory)).toEqual({
      path: join(root, 'interop.cjs'),
      publicSubpath: 'bundler-interop',
    });
  });

  it('selects the nested implementation runtime interop entry', () => {
    packageAt(
      directory,
      { ...rootExports, './bundler-interop': './interop.js' },
      ['interop.js'],
      runtimeName,
    );
    const implementation = join(directory, 'custom');
    const root = packageAt(
      implementation,
      { ...rootExports, './bundler-interop': './custom.mjs' },
      ['custom.mjs'],
      runtimeName,
    );
    expect(resolvePath(runtimeName, join(implementation, 'entry.cjs'))).toBe(
      join(root, 'custom.mjs'),
    );
  });

  it('does not borrow another installation runtime interop entry', () => {
    packageAt(directory, undefined, ['bundler-interop'], runtimeName);
    const implementation = join(directory, 'custom');
    const root = packageAt(implementation, undefined, [], runtimeName);
    expect(resolvePath(runtimeName, join(implementation, 'entry.cjs'))).toBe(
      join(root, 'index.cjs'),
    );
  });

  it('respects a blocked runtime interop export', () => {
    const root = packageAt(
      directory,
      { ...rootExports, './bundler-interop': null },
      ['bundler-interop'],
      runtimeName,
    );
    expect(resolvePath(runtimeName, directory)).toBe(join(root, 'index.cjs'));
  });

  it('reports a malformed runtime interop export', () => {
    packageAt(
      directory,
      { ...rootExports, './bundler-interop': '../outside.js' },
      [],
      runtimeName,
    );
    expect(() => resolvePath(runtimeName, directory)).toThrow(
      /Invalid "exports" target/,
    );
  });
});
