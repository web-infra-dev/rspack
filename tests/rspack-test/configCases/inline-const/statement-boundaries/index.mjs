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

it('does not insert a separator inside a parenthesized callee', () => {
  let i = 0;
  i++
  (b.toFixed)()
  expect(i).toEqual(1);
});
