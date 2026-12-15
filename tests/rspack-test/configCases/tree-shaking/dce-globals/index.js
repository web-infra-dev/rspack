import fs from 'node:fs';
import { SourceMapConsumer } from 'source-map';
import { pad, options } from './fallback.mjs';
import { run, shadow } from './subject.mjs';

it('resolves literal reads and preserves the provided initializer in a removed function', async () => {
  expect(run()).toBe('production42');
  expect(run.toString()).not.toContain('unused');
  expect(globalThis.dceGlobals).toBe(1);
  expect(shadow(true, { mode: 'local' })).toBe('local');
  expect(shadow(false, {})).toBe(16);
  const lines = fs.readFileSync(__filename, 'utf8').split('\n');
  const line = lines.findIndex(text => text.includes('return "production" + marker()'));
  const consumer = await new SourceMapConsumer(JSON.parse(fs.readFileSync(__filename + '.map', 'utf8')));
  try {
    const pos = consumer.originalPositionFor({line: line + 1, column: lines[line].indexOf(' + marker()')});
    expect(pos.source).toMatch(/subject\.mjs$/);
    expect(pos.line).toBe(10);
    expect(pos.column).toBe(17);
  } finally {
    consumer.destroy?.();
  }
});

it('retains initialization after a Define rewrite moves a provided reference', () => {
  expect(options).toEqual({ DEBUG: false });
  expect(pad).toHaveLength(256);
  expect(globalThis.dceGlobals).toBe(1);
});
