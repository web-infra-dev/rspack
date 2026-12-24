import { middle } from './middle';

const { read } = require('./reader');

it('keeps the only public member as the root of the cycle', () => {
  expect(middle(3)).toBe('BCAB');
  expect(read(2)).toBe('BCA');
});
