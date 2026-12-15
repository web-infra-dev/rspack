import { annotated, mixed, effects, live, branches, switchTDZ, tdz } from './declarations.mjs';
import { subject } from './subject';
import { bindings, excluded } from './bindings.mjs';
import { evalBeforeDeclaration, evalBindings, evaluate, indirectEval, noEvalHere, reachableEval } from './evaluation.mjs';
import defaultEntry, { exported, nested } from './graph.mjs';
import fs from 'node:fs';
import { SourceMapConsumer } from 'source-map';

it('removes unreachable declarations before scanning their dependencies', () => {
  expect(subject()).toBe('surviving statement');
  expect(globalThis.dceLog).toEqual(['init', 'subject']);
  expect(subject.toString()).not.toContain('unusedLocal');
  const [early, callback, returned, shadow] = bindings();
  expect([early, callback, returned(), shadow]).toEqual([1, 2, 3, 4]);
  expect(bindings.toString()).not.toContain('outer unused');
  for (const name of ['inBlock', 'asyncLocal', 'generatorLocal', 'recursive']) {
    expect(excluded.toString()).not.toContain(name);
  }
  expect(excluded.toString()).toContain('function duplicate');
});

it('follows live references through cycles, closures and default parameters', () => {
  expect(exported(3)).toBe(42);
  expect(nested()).toBe(true);
  expect(defaultEntry()).toBe(7);
  for (const name of ['leaf', 'middle', 'root', 'unusedEval']) {
    expect(defaultEntry.toString()).not.toContain('function ' + name);
  }
});

it('protects functions visible to reachable eval calls', () => {
  expect(evaluate()).toBe(5);
  expect(reachableEval()).toBe(9);
  expect(evalBeforeDeclaration()).toBe(9);
  expect(indirectEval()).toBe(7);
  expect(noEvalHere()).toBe(6);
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

it('prunes mixed declaration graphs without dropping observable initializers', () => {
  expect(annotated()).toBe(7);
  expect(mixed()).toBe(10);
  expect(branches()).toBe(42);
  expect(live()).toBe(42);
  expect(effects()).toEqual(['init', 'key', 'static', 'block', 'getter', 'getter']);
  expect(evalBindings()).toBe(6);
  expect(tdz).toThrow(ReferenceError);
  expect(() => switchTDZ(1)).toThrow(ReferenceError);
  expect(branches.toString()).not.toContain('disabled');
  expect(branches.toString()).not.toContain('function discarded');
  expect(mixed.toString()).not.toContain('recursive');
});
