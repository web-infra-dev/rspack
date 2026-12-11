import { subject } from './subject';
import { bindings, excluded } from './bindings.mjs';
import { evaluate } from './evaluation.mjs';
import fs from 'node:fs';
import { SourceMapConsumer } from 'source-map';

it('removes only unreferenced local declarations before scanning their dependencies', () => {
  expect(subject()).toBe('surviving statement');
  expect(globalThis.localDceLog).toEqual(['init', 'subject']);
  expect(subject.toString()).not.toContain('unusedLocal');
  const [early, callback, returned, shadow] = bindings();
  expect([early, callback, returned(), shadow]).toEqual([1, 2, 3, 4]);
  expect(bindings.toString()).not.toContain('outer unused');
  for (const name of ['inBlock', 'asyncLocal', 'generatorLocal', 'duplicate', 'recursive']) {
    expect(excluded.toString()).toContain('function' + (name === 'generatorLocal' ? '* ' : ' ') + name);
  }
  expect(evaluate()).toBe(5);
});

it('preserves source positions after a removed declaration', async () => {
  const code = fs.readFileSync(__filename, 'utf8');
  const map = JSON.parse(fs.readFileSync(__filename + '.map', 'utf8'));
  const lines = code.split('\n');
  const line = lines.findIndex(text => text.includes("return " + "'surviving statement'"));
  const consumer = await new SourceMapConsumer(map);
  try {
    const original = consumer.originalPositionFor({ line: line + 1, column: lines[line].indexOf('return') });
    expect(original.source).toMatch(/subject\.js$/);
    expect(original.line).toBe(9);
  } finally {
    consumer.destroy?.();
  }
});
