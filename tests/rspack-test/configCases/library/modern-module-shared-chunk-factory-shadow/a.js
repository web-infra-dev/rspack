import { get } from './wrapper.js';

export const a = get;

it('generated factory binding does not shadow a free variable in entry a', () => {
  expect(get()).toBe('undefined');
});
