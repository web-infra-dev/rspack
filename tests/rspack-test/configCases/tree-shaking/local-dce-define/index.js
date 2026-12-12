import fs from 'node:fs';
import { SourceMapConsumer } from 'source-map';
import { live, other, shadow, math, lazy, readHidden, afterDefine, singlePass } from './subject';
import { fallback } from './fallback';
import { imported } from './shadow-import';
import { loadLiteral, values, mode, located, callValue } from './literal';

it('binds replacements in the use-site scope before eliminating functions', async () => {
  expect(live()).toEqual([21, 21, 21, 21]);
  expect(other()).toBe(42);
  expect(shadow(() => 7)).toBe(7);
  expect(shadow.toString()).not.toContain('function bar');
  expect(live.toString()).not.toContain('function unused');
  expect(math()).toBe(7);
  expect(imported()).toBe(12);
  expect(imported.toString()).not.toContain('function unusedImport');
  expect(singlePass()).toBeCloseTo(2.71828);
  expect(readHidden()).toBe(8);
  expect((await lazy()).default).toBe(9);
});

it('keeps the local target of a Define when another replacement cannot be parsed', () => {
  expect(fallback()).toBe(7);
});

it('maps a surviving statement after a multiline Define to its original line', async () => {
  expect(afterDefine()).toBe('after-multiline-define');
  const lines = fs.readFileSync(__filename, 'utf8').split('\n');
  const line = lines.findIndex(text => /^\s*function afterDefine\(/.test(text));
  const map = JSON.parse(fs.readFileSync(__filename + '.map', 'utf8'));
  const consumer = await new SourceMapConsumer(map);
  try {
    const pos = consumer.originalPositionFor({ line: line + 1, column: lines[line].indexOf('return') });
    expect(pos.source).toMatch(/subject\.js$/);
    expect(pos.line).toBe(17);
  } finally {
    consumer.destroy?.();
  }
});

it('evaluates literal definitions during dependency collection', async () => {
  expect(values).toEqual(['ab', 16, false, null, 'number', 'object']);
  expect(mode).toBe('production');
  expect(located).toBe('production12');
  expect(() => callValue()).toThrow(TypeError);
  expect((await loadLiteral()).default).toBe(9);
  expect(loadLiteral.toString()).not.toContain('function unused');
});
