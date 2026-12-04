import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { SourceMapConsumer } from 'source-map';
import { mapped } from './mapped';

it('resolves a mapped position after a UTF-16 surrogate pair', async () => {
  Reflect.set(globalThis, '__indexedMapFixtureValue', 'marker');
  try {
    expect(mapped()).toBe('🚀marker');
  } finally {
    Reflect.deleteProperty(globalThis, '__indexedMapFixtureValue');
  }

  const filename = join(__dirname, BUNDLE_FILENAME);
  const code = readFileSync(filename, 'utf8');
  const map = JSON.parse(readFileSync(filename + '.map', 'utf8'));
  expect(Array.isArray(map.sections)).toBe(EXPECT_INDEXED_MAP);
  expect(/^\/\/# sourceMappingURL=/m.test(code)).toBe(!EXPECT_HIDDEN_MAP);
  if (EXPECT_NO_SOURCES) {
    for (const section of map.sections) {
      expect(section.map.sourcesContent).toBeUndefined();
    }
  }
  if (EXPECT_DEBUG_ID) {
    expect(map.debugId).toEqual(expect.any(String));
    expect(code).toContain(`//# debugId=${map.debugId}`);
  }

  const match = /return prefix \+ globalThis\.__indexedMapFixtureValue/.exec(code);
  expect(match).not.toBeNull();
  const prefix = code.slice(0, match.index);
  const lines = prefix.split('\n');
  const consumer = await new SourceMapConsumer(map);
  try {
    if (EXPECT_INDEXED_MAP) {
      const generatedOnly = map.sections.filter(
        (section) => section.map.sources.length === 0,
      );
      expect(generatedOnly.length).toBeGreaterThan(0);
      for (const section of generatedOnly) {
        expect(section.offset.column).toBeGreaterThan(0);
        expect(section.map.mappings).toBe('A');
        expect(
          consumer.originalPositionFor({
            line: section.offset.line + 1,
            column: section.offset.column,
          }).source,
        ).toBeNull();
      }
    }
    const original = consumer.originalPositionFor({
      line: lines.length,
      column: lines.at(-1).length,
    });
    expect(original.source).toMatch(/\/mapped\.js$/);
    expect(original.line).toBe(2);
    expect(original.column).toBe("  const prefix = '🚀'; ".length);
  } finally {
    consumer.destroy();
  }
});

it('uses regular maps for single sections at the origin and after raw text', async () => {
  for (const [kind, line, column] of [
    ['origin', 1, 0],
    ['offset', 2, "'🚀'; ".length],
  ]) {
    const asset = BUNDLE_FILENAME.replace(/\.js$/, `.${kind}.js`);
    const filename = join(__dirname, asset);
    const map = JSON.parse(readFileSync(filename + '.map', 'utf8'));
    expect(map.sections).toBeUndefined();
    expect(map.file).toBe(asset);
    if (EXPECT_NO_SOURCES) {
      expect(map.sourcesContent).toBeUndefined();
    } else {
      expect(map.sourcesContent).toEqual(['globalThis.singleSection = 1;\n']);
    }
    if (EXPECT_DEBUG_ID) {
      expect(map.debugId).toEqual(expect.any(String));
      expect(readFileSync(filename, 'utf8')).toContain(`//# debugId=${map.debugId}`);
    }
    const consumer = await new SourceMapConsumer(map);
    try {
      const original = consumer.originalPositionFor({ line, column });
      expect(original.source).toMatch(/single-section\.js$/);
      expect(original.line).toBe(1);
      expect(original.column).toBe(0);
      if (column) {
        expect(
          consumer.originalPositionFor({ line, column: column - 1 }).source,
        ).toBeNull();
      }
    } finally {
      consumer.destroy();
    }
  }
});

it('preserves the original metadata of a single source map', () => {
  const asset = BUNDLE_FILENAME.replace(/\.js$/, '.leaf.js');
  const filename = join(__dirname, asset);
  const map = JSON.parse(readFileSync(filename + '.map', 'utf8'));
  expect(map.sections).toBeUndefined();
  expect(map.file).toBe(asset);
  expect(map.sourceRoot).toBe('original/');
  expect(map.ignoreList).toEqual([0]);
  expect(map.sourcesContent).toEqual(
    EXPECT_NO_SOURCES ? undefined : ['globalThis.leaf = 1;\n'],
  );
  if (EXPECT_DEBUG_ID) {
    expect(readFileSync(filename, 'utf8')).toContain(`//# debugId=${map.debugId}`);
  } else {
    expect(map.debugId).toBe('01234567-89ab-cdef-0123-456789abcdef');
  }
});

it('preserves each mapped leaf in nested concatenations', async () => {
  const offsets = [
    { line: 0, column: "'🚀'; ".length },
    { line: 0, column: "'🚀'; let nestedA = 1; ".length },
    { line: 1, column: 0 },
  ];
  const names = ['nested-a.js', 'nested-b.js', 'nested-c.js'];
  for (const kind of ['nested', 'cached-nested']) {
    const asset = BUNDLE_FILENAME.replace(/\.js$/, `.${kind}.js`);
    const map = JSON.parse(readFileSync(join(__dirname, asset + '.map'), 'utf8'));
    if (EXPECT_INDEXED_MAP) {
      const mapped = map.sections.filter(({ map }) => map.sources.length > 0);
      expect(mapped.map(({ offset }) => offset)).toEqual(offsets);
      expect(mapped.map(({ map }) => map.sources.length)).toEqual([1, 1, 1]);
    }
    const consumer = await new SourceMapConsumer(map);
    try {
      for (const [index, { line, column }] of offsets.entries()) {
        const original = consumer.originalPositionFor({ line: line + 1, column });
        expect(original.source.split('/').at(-1)).toBe(names[index]);
        expect(original.line).toBe(1);
        expect(original.column).toBe(0);
      }
    } finally {
      consumer.destroy();
    }
  }
});

it('preserves restored cached content and mappings', () => {
  const asset = BUNDLE_FILENAME.replace(/\.js$/, '.restored-cache.js');
  const filename = join(__dirname, asset);
  const map = JSON.parse(readFileSync(filename + '.map', 'utf8'));
  expect(readFileSync(filename, 'utf8')).toContain('let cachedOnly = 1;');
  expect(map.sources).toEqual([expect.stringMatching(/cached-only\.js$/)]);
});
