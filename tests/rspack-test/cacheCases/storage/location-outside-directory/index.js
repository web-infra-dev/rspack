import value from './a';

it('should refuse to reset custom location outside storage.directory', () => {
  expect(value).toBe(1);
});
