const fs = require('fs');
const path = require('path');

const results = JSON.parse(
  fs.readFileSync(path.join(__dirname, 'results.json'), 'utf-8'),
);

it('should run on the main thread without cloning when numWorkers is 0', () => {
  expect(results).toEqual({
    isMainThread: true,
    sameFunction: true,
    sameError: true,
    missing: true,
  });
});
