import { subject } from './subject.mjs';

it('preserves provided initialization in encounter order without keeping dead declarations', () => {
  expect(globalThis.provideOrder).toEqual(['first', 'second', 'last']);
  expect(subject()).toEqual([42, 2, 1]);
  const code = subject.toString();
  for (const name of ['unused', 'dead', 'UnusedClass', 'shadowed', 'unreachable', 'afterReturn', 'missing-']) {
    expect(code).not.toContain(name);
  }
});

// A raw Define replacement did not reference the provided name in the input.
function replaced() {
  return TEXT;
}

function condition() {
  if (typeof require !== 'function') return skipped;
}

export const marker = true;
