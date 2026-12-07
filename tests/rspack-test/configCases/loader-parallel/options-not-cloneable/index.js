import value from './lib.js';
import compilerLoaderValue from './lib.js?compiler-loader';

it('should downgrade uncloneable options from parallel to false and run on main thread', () => {
  expect(value).toEqual({
    parallel: false,
    isMainThread: true,
    transformed: 'ok',
  });
});

it('should omit unserializable compiler.options.loader fields in parallel workers with a warning', () => {
  expect(compilerLoaderValue).toEqual({
    target: 'web',
    cloneableValue: 'ok',
    hasUncloneable: false,
  });
});
