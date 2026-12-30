const fs = require('fs');
const path = require('path');

const results = JSON.parse(
  fs.readFileSync(path.join(__dirname, 'results.json'), 'utf-8'),
);

it('should keep the name, message, stack and cloneable properties of errors', () => {
  expect(results.thrown).toEqual({
    isError: true,
    name: 'RangeError',
    message: 'out of range',
    code: 'E_RANGE',
    hasWorkerStack: true,
    hasUncloneable: false,
  });
  expect(results.aggregate).toEqual({
    isAggregateError: true,
    message: 'several',
    messages: ['first', 'second'],
  });
  expect(results.primitive).toBe('plain text');
  expect(results.undefinedValue).toBe('undefined');
});

it('should reject when the export or module is missing', () => {
  expect(results.missingExport).toMatch(/worker\.js has no export named nope$/);
  expect(results.constantExport).toMatch(
    /worker\.js has no export named constant$/,
  );
  expect(results.missingModule).toMatch(/Cannot find module .*missing\.js/);
});

it('should reject values that cannot be cloned', () => {
  expect(results.uncloneableArgument).toMatch(/could not be cloned/);
  expect(results.uncloneableResult).toMatch(/could not be cloned/);
});

it('should keep running calls after errors', () => {
  expect(results.afterErrors).toBe('alive');
});
