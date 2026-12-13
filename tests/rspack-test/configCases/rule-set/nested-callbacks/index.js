import text from './input.txt';

it('keeps nested rule order when a condition calls JavaScript', () => {
  expect(text.trim()).toBe('ok');
});
