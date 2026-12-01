import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'rstack/test';
import { resolveRuntimeEntry } from '../../src/container/resolveRuntimeEntry';

const name = '@module-federation/runtime';
let directory: string;

beforeEach(() => {
  directory = realpathSync(mkdtempSync(join(tmpdir(), 'rspack-mf-entry-')));
});

afterEach(() => rmSync(directory, { recursive: true, force: true }));

function packageAt(
  root: string,
  exports: Record<string, unknown> | undefined,
  files: string[] = [],
) {
  const packageRoot = join(root, 'node_modules', name);
  mkdirSync(packageRoot, { recursive: true });
  writeFileSync(
    join(packageRoot, 'package.json'),
    JSON.stringify({ name, main: './index.cjs', type: 'module', exports }),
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
  it('prefers the public bundler entry over the CommonJS and legacy ESM entries', () => {
    const root = packageAt(
      directory,
      { ...rootExports, './bundler': './bundler.js', './*': './*' },
      ['bundler.js', 'dist/index.js'],
    );
    expect(resolveRuntimeEntry(name, directory)).toBe(join(root, 'bundler.js'));
  });

  it('supports the exported ESM entry of an older package without a bundler entry', () => {
    const root = packageAt(directory, { ...rootExports, './*': './*' }, [
      'dist/index.js',
    ]);
    expect(resolveRuntimeEntry(name, directory)).toBe(join(root, 'dist/index.js'));
  });

  it('preserves require conditions on a conditional public bundler entry', () => {
    const root = packageAt(
      directory,
      {
        ...rootExports,
        './bundler': { import: './bundler.js', require: './bundler.cjs' },
      },
      ['bundler.js', 'bundler.cjs'],
    );
    expect(resolveRuntimeEntry(name, directory)).toBe(join(root, 'bundler.cjs'));
  });

  it('preserves a CommonJS-only package', () => {
    const root = packageAt(directory, rootExports);
    expect(resolveRuntimeEntry(name, directory)).toBe(join(root, 'index.cjs'));
  });

  it('preserves a package that does not expose its package metadata', () => {
    const root = packageAt(
      directory,
      { '.': './index.cjs', './bundler': './bundler.js' },
      ['bundler.js'],
    );
    expect(resolveRuntimeEntry(name, directory)).toBe(join(root, 'index.cjs'));
  });

  it('selects ESM from the nested implementation instead of the application package', () => {
    packageAt(directory, { ...rootExports, './bundler': './bundler.js' }, [
      'bundler.js',
    ]);
    const implementation = join(directory, 'custom');
    const root = packageAt(
      implementation,
      { ...rootExports, './bundler': './custom.mjs' },
      ['custom.mjs'],
    );
    expect(resolveRuntimeEntry(name, join(implementation, 'entry.cjs'))).toBe(
      join(root, 'custom.mjs'),
    );
  });

  it('does not borrow a missing ESM entry from another installation', () => {
    packageAt(directory, undefined, ['bundler.js', 'dist/index.js']);
    const implementation = join(directory, 'custom');
    const root = packageAt(implementation, undefined);
    expect(resolveRuntimeEntry(name, join(implementation, 'entry.cjs'))).toBe(
      join(root, 'index.cjs'),
    );
  });

  it('does not bypass an explicitly blocked ESM export', () => {
    const root = packageAt(
      directory,
      { ...rootExports, './bundler': null, './dist/index.js': null },
      ['bundler.js', 'dist/index.js'],
    );
    expect(resolveRuntimeEntry(name, directory)).toBe(join(root, 'index.cjs'));
  });

  it('reports a malformed optional export instead of hiding the invalid package', () => {
    packageAt(directory, { ...rootExports, './bundler': '../outside.js' });
    expect(() => resolveRuntimeEntry(name, directory)).toThrow(
      /Invalid "exports" target/,
    );
  });

  it('preserves the missing runtime error', () => {
    expect(() => resolveRuntimeEntry(name, directory)).toThrow(
      /Cannot find module/,
    );
  });
});
