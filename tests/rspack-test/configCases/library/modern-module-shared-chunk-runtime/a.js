import shared from './shared.cjs';

export const a = () => shared.value;

it('loads the shared CommonJS module from entry a', () => {
  expect(a()).toBe(42);
});
