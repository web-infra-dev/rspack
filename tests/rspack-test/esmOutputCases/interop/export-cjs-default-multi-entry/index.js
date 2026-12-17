export { default as value } from './foo.cjs';

it('should re-export a CommonJS default from another entry', async () => {
  const { value } = await import(
    /* webpackIgnore: true */ './main.mjs'
  );
  const foo = await import(/* webpackIgnore: true */ './foo.mjs');
  expect(value).toBe(42);
  expect(foo.default).toBe(value);
});
