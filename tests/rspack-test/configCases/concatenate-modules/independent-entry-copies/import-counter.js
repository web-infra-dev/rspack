import { increment } from './counter';
import { next } from './mid';

it('shares the counter across direct and transitive imports', () => {
  expect([next(), increment()]).toEqual([1, 2]);
});
