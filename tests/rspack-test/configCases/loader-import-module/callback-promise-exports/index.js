import settledFromCallback from './loader.mjs!./settled.cjs?settled';
import settledFromPromise from './loader.mjs!./settled.cjs?promise';
import pendingFromCallback from './loader.mjs!./pending.cjs';
import rejectedFromCallback from './loader.mjs!./rejected.cjs';

it('should pass exported Promise directly to importModule callback without unwrapping', () => {
  expect(settledFromCallback).toEqual({
    isPromise: true,
    settledValue: 'settled',
  });
});

it('should still unwrap exported Promise when using importModule without callback', () => {
  expect(settledFromPromise).toEqual({
    isPromise: false,
    value: 'settled',
  });
});

it('should not hang importModule callback when module exports a pending Promise', () => {
  expect(pendingFromCallback).toEqual({
    isPromise: true,
    typeofExports: 'object',
  });
});

it('should pass exported rejected Promise to importModule callback as exports instead of error', () => {
  expect(rejectedFromCallback).toEqual({
    isPromise: true,
    typeofExports: 'object',
  });
});
