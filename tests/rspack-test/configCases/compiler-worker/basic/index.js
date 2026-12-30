const fs = require('fs');
const path = require('path');

const results = JSON.parse(
  fs.readFileSync(path.join(__dirname, 'results.json'), 'utf-8'),
);

it('should run exports of CommonJS and ESM modules on worker threads', () => {
  for (const name of ['cjs', 'esm', 'asyncEsm']) {
    expect(results[name]).toEqual({ isMainThread: false, sum: 3, product: 6 });
  }
});

it('should clone arguments and results', () => {
  expect(results.clone).toEqual({
    map: true,
    date: true,
    undefinedArgument: true,
    bytes: [1, 2, 3],
    inputBytes: [1, 2, 3],
  });
});

it('should share one worker per module', () => {
  expect(results.shared).toEqual({
    samePath: true,
    fileUrl: true,
    numWorkers: true,
    inline: false,
  });
});

it('should run calls in parallel', () => {
  expect(results.concurrent).toEqual(Array.from({ length: 32 }, (_, i) => i));
});
