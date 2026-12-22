import { left } from './left';
import { right } from './right';
import { even } from './even';
import { shared } from './shared';
import url from './asset.txt';

it('joins a diamond and a cycle while preserving live bindings', async () => {
  expect(left()).toBe(1);
  expect(right()).toBe(2);
  expect(even(6)).toBe(true);
  expect(even(7)).toBe(false);
  expect(url).toMatch(/\.txt$/);
  const lazy = await import('./lazy');
  expect(lazy.read()).toBe(shared);
});
