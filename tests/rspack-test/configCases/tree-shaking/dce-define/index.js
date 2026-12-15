import { disabled, enabled, middle, afterJump, deadEval } from './worklist';
import { branches, shortCircuit, loops, afterReturn, shadowed, sideEffects, controlFlow, unknownCase, lexicalAfterReturn, lexicalInSwitch, meta, afterTry, withFinally, canContinue } from './conditions';
import fs from 'node:fs';
import { SourceMapConsumer } from 'source-map';
import { live, other, shadow, math, lazy, readHidden, afterDefine, singlePass, destructure } from './subject';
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

it('retains only the local functions referenced by expanded object and array definitions', () => {
  expect(destructure()).toEqual([42, 'object', 'function', 42]);
  expect(destructure.toString()).not.toContain('unusedHandler');
});

it('keeps the local target of a Define when another replacement cannot be parsed', () => {
  expect(fallback()).toBe(7);
});

it('maps positions after multiline and literal definitions back to the original source', async () => {
  expect(afterDefine()).toBe('after-multiline-define');
  const lines = fs.readFileSync(__filename, 'utf8').split('\n');
  const line = lines.findIndex(text => /^\s*function afterDefine\(/.test(text));
  const map = JSON.parse(fs.readFileSync(__filename + '.map', 'utf8'));
  const consumer = await new SourceMapConsumer(map);
  try {
    const pos = consumer.originalPositionFor({ line: line + 1, column: lines[line].indexOf('return') });
    expect(pos.source).toMatch(/subject\.js$/);
    expect(pos.line).toBe(17);

    const prefix = 'const located = "production" + ';
    const locatedLine = lines.findIndex(text => text.trimStart().startsWith(prefix));
    const marker = consumer.originalPositionFor({
      line: locatedLine + 1,
      column: lines[locatedLine].indexOf(prefix) + prefix.length,
    });
    expect(marker.source).toMatch(/literal\.js$/);
    expect(marker.line).toBe(11);
    expect(marker.column).toBe(46);
  } finally {
    consumer.destroy?.();
  }
});

it('applies literal definitions before DCE and dependency collection', async () => {
  expect(values).toEqual(['ab', 16, false, null, 'number', 'object']);
  expect(mode).toBe('production');
  expect(located).toBe('production12');
  expect(() => callValue()).toThrow(TypeError);
  expect((await loadLiteral()).default).toBe(9);
  expect(loadLiteral.toString()).not.toContain('function unused');
});

it('uses the same Define values for reachability and emitted branches', () => {
  expect(branches()).toBe(42);
  expect(shortCircuit()).toEqual([false, 'ab', false, 0]);
  expect(loops()).toEqual([['init'], undefined, undefined]);
  expect(afterReturn()).toBe(7);
  for (const fn of [branches, shortCircuit, loops, afterReturn]) {
    expect(fn.toString()).not.toContain('function debug');
  }
  expect(shadowed(true, { env: { NODE_ENV: 'test' } }, true)).toBe(42);
  expect(shadowed(false, { env: { NODE_ENV: 'test' } }, true)).toBe(0);
  expect(sideEffects([])).toEqual(['test']);
});

it('retains switch fallthrough and effects of unknown case tests', () => {
  expect(controlFlow()).toEqual(['match', 'fallthrough', 1]);
  expect(controlFlow.toString()).not.toContain('function debug');
  const log = [];
  expect(unknownCase('test', log)).toBe('matched');
  expect(unknownCase('other', log)).toBe('default');
  expect(log).toEqual(['tested', 'tested']);
});

it('preserves uninitialized bindings across jumps and stops testing cases on a match', () => {
  expect(lexicalAfterReturn()).toThrow(ReferenceError);
  expect(lexicalInSwitch()).toThrow(ReferenceError);
  expect(meta()).toBe(42);
});

it('uses a single reachability decision for declarations and dependencies after try', () => {
  expect(afterTry(true)).toBe(1);
  expect(afterTry(false)).toBe(2);
  expect(afterTry.toString()).not.toContain('function debug');
  const log = [];
  expect(withFinally(log)).toBe(3);
  expect(log).toEqual(['try']);
  expect(canContinue(true)).toBe(5);
  expect(canContinue(false)).toBe(4);
});

it('expands only reachable declaration chains after Define', async () => {
  expect(disabled()).toBe(42);
  for (const name of ['function a', 'const b', 'class C', 'function recursive']) {
    expect(disabled.toString()).not.toContain(name);
  }
  expect((await enabled()).default).toBe(9);
  expect(middle()).toBe(42);
  expect(afterJump()).toThrow(ReferenceError);
  expect(deadEval()).toBe(42);
  expect(deadEval.toString()).not.toContain('function target');
});
