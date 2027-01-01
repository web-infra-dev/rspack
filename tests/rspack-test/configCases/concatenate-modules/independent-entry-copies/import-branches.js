import { next } from './mid';
import { other } from './side';

it('uses the same counter down both paths', () => {
  expect([next(), other()]).toEqual([1, 2]);
});
