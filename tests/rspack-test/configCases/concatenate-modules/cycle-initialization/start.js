import { left } from './left';

it('enters the outer cycle through left', () => {
  expect(left(100)).toBe(110);
});
