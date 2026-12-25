import shared from './shared.cjs';

export const c = () => shared.value;

it('loads the shared CommonJS module from entry c', () => {
  expect(c()).toBe(42);
});
