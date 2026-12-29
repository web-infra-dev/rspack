import { read } from './cycle';

const { step } = require('./step');

it('shares the suffix between the cycle and the CommonJS consumer', () => {
  expect([read(2), step()]).toEqual([1, 2]);
});
