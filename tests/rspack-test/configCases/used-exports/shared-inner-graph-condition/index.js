import { first } from './shared';
import { used } from './leaf';

it('keeps per-import inline and branch checks within one used export', () => {
  expect(first()).toBe(13);
  expect(used).toEqual([true, true, false, false, false]);
});
