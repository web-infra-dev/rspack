import { get } from './wrapper.js';

export const b = get;

it('generated factory binding does not shadow a free variable in entry b', () => {
  expect(get()).toBe('undefined');
});
