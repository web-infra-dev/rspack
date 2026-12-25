import fs from 'fs';
import shared from './shared.cjs';

export const a = () => shared.value;

it('loads the shared CommonJS module from entry a', () => {
  expect(a()).toBe(42);
});

it('does not pull sibling entries into the shared chunk', () => {
  const files = fs.readdirSync(import.meta.dirname).filter(f => f.endsWith('.mjs'));
  const shared = files.filter(f => !['a.mjs', 'b.mjs', 'c.mjs'].includes(f));
  expect(shared.length).toBeGreaterThan(0);
  for (const file of shared) {
    const code = fs.readFileSync(new URL(file, import.meta.url), 'utf-8');
    expect(code).not.toContain('./a.mjs');
    expect(code).not.toContain('./b.mjs');
    expect(code).not.toContain('./c.mjs');
  }
  for (const entry of ['a.mjs', 'b.mjs', 'c.mjs']) {
    const code = fs.readFileSync(new URL(entry, import.meta.url), 'utf-8');
    for (const sibling of ['a.mjs', 'b.mjs', 'c.mjs']) {
      if (sibling !== entry) expect(code).not.toContain(`./${sibling}`);
    }
  }
});
