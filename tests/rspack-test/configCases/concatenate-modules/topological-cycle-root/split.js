import { odd } from './odd';
const { read } = require('./right');

it('keeps both factories when the two groups use different members', () => {
  expect(odd(3)).toBe(true);
  expect(read()).toBe(true);
});
