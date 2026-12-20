import shared from './shared.cjs';

export const b = () => shared.value;

it('loads the shared CommonJS module from entry b', () => {
  expect(b()).toBe(42);
});
