import { read } from './cycle';

it('absorbs the cycle and the private suffix', () => {
  expect(read(2)).toBe(1);
});
