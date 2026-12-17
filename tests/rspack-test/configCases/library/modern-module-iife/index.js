import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { format } from 'node:util';
import { createContext, runInContext } from 'node:vm';

for (const variant of ['unminified', 'minified']) {
  const run = (entry, globals = {}) => {
    const source = readFileSync(join(__TEST_DIST_PATH__, variant, `${entry}.mjs`), 'utf8');
    const context = createContext(globals);
    runInContext(source, context, {
      importModuleDynamically: (request) => import(/* webpackIgnore: true */ request),
    });
    return context;
  };

  it(`runs each ${variant} IIFE entry once without exposing mount`, () => {
    for (const entry of ['main', 'commonjs']) {
      const context = run(entry, { mountCount: 0 });
      expect(context).toEqual({ mountCount: 1 });
      expect(runInContext('typeof mount', context)).toBe('undefined');
    }
  });

  it(`keeps ${variant} dynamic dependencies lazy in the same IIFE`, async () => {
    const context = run('dynamic', { order: [] });
    expect(context.order).toEqual(['before', 'after']);
    const [first, second] = await context.done;
    expect(context.order).toEqual(['before', 'after', 'dep']);
    expect(first.value).toBe(42);
    expect(second).toBe(first);
  });

  it(`keeps import() native for ${variant} externals`, async () => {
    const context = run('external', {
      'node:fs': { readFileSync: 'global' },
      require: (name) => ({ value: name }),
    });
    expect(context.result).toEqual(['node:path', 'global']);
    const [external, shared, lazy] = await context.done;
    expect(external.join).toBe(join);
    expect(shared.readFileSync).toBe(readFileSync);
    expect(lazy.format).toBe(format);
  });

  it(`provides one import.meta object per module in the ${variant} script`, () => {
    const context = run('meta', { key: 'custom' });
    expect(context.result).toStrictEqual({
      value: 42,
      same: true,
      other: undefined,
      url: undefined,
      mode: 'test',
      local: 7,
    });
  });
}

it('can import and call mount when the IIFE is disabled', async () => {
  globalThis.mountCount = 0;
  const { mount } = await import(/* webpackIgnore: true */ './widget.mjs');
  expect(globalThis.mountCount).toBe(1);
  expect(mount()).toBe(2);
});
