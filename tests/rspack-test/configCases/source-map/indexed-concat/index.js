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

  const filename = join(__dirname, 'bundle.js');
  const code = readFileSync(filename, 'utf8');
  const map = JSON.parse(readFileSync(filename + '.map', 'utf8'));
  expect(Array.isArray(map.sections)).toBe(EXPECT_INDEXED_MAP);

  const match = /return ['"]🚀['"] \+ globalThis\.__indexedMapFixtureValue/.exec(
    code,
  );
  expect(match).not.toBeNull();
  const prefix = code.slice(0, match.index + match[0].indexOf('globalThis'));
  const lines = prefix.split('\n');
  const consumer = await new SourceMapConsumer(map);
  try {
    const original = consumer.originalPositionFor({
      line: lines.length,
      column: lines.at(-1).length,
    });
    expect(original.source).toMatch(/\/mapped\.js$/);
    expect(original.line).toBe(2);
    expect(original.column).toBe(16);
  } finally {
    consumer.destroy();
  }
});
