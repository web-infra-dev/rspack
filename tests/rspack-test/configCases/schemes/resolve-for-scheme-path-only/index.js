import actual from 'mapped:payload';

it('should handle scheme vs schemeless raw overrides correctly', () => {
  expect(actual).toBe(42);
  expect(() => require('fixture:payload')).toThrow(/Unhandled scheme/);
});
