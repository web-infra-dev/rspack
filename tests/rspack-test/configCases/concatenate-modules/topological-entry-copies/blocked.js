import { increment } from './counter';
import { step } from './step';

const { next } = require('./mid');
it('keeps the same counter across all three paths', () => {
  expect([increment(), step(), next()]).toEqual([1, 2, 3]);
});
