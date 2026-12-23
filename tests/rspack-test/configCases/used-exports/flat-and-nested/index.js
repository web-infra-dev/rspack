import { first, second } from './flat';
import { nested } from './barrel';
import { used } from './leaf';

it('propagates every changed export and follows nested references', () => {
  expect([first(), second(), nested.third()]).toEqual([1, 2, 3]);
  expect(used).toEqual([true, true, true, false]);
});
