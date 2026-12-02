import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { runInNewContext } from 'node:vm';

for (const variant of ['unminified', 'minified']) {
  it(`runs each ${variant} IIFE entry once without exposing mount`, () => {
    for (const entry of ['main', 'commonjs']) {
      const source = readFileSync(join(__TEST_DIST_PATH__, variant, `${entry}.mjs`), 'utf8');
      const context = { mountCount: 0 };
      runInNewContext(source, context);
      expect(context.mountCount).toBe(1);
      expect(context.mount).toBeUndefined();
    }
  });
  it(`keeps ${variant} dynamic dependencies lazy in the same IIFE`, async () => {
    const source = readFileSync(join(__TEST_DIST_PATH__, variant, 'dynamic.mjs'), 'utf8');
    const context = { order: [] };
    runInNewContext(source, context);
    expect(context.order).toEqual(['before', 'after']);
    await context.done;
    expect(context.order).toEqual(['before', 'after', 'dep', 'then']);
    expect(context.result).toEqual([42, 42]);
  });
}

it('can import and call mount when the IIFE is disabled', async () => {
  globalThis.mountCount = 0;
  const { mount } = await import(/* webpackIgnore: true */ './widget.mjs');
  expect(globalThis.mountCount).toBe(1);
  expect(mount()).toBe(2);
});
