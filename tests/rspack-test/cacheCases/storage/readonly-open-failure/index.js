import value from './a';

it('should not reset corrupt cache in readonly mode', () => {
  expect(value).toBe(1);
});
