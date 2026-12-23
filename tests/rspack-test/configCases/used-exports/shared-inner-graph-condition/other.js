import { second } from './shared';
import { used } from './leaf';

it('evaluates the same export conditions again for another runtime', () => {
  expect(second()).toBe(17);
  expect(used).toEqual([false, false, true, true, false]);
});
