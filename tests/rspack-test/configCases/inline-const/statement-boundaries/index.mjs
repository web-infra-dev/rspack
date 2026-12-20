import { a } from './a.mjs';
import b, { readB } from './b.mjs';

it('preserves statement boundaries around inlined imports', () => {
  {
    a
    b
  }
  expect([a, b]).toEqual([1, 2]);
  expect(readB()).toEqual(2);
});
