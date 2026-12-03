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
