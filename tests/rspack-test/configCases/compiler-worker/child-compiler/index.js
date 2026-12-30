const fs = require('fs');
const path = require('path');

const results = JSON.parse(
  fs.readFileSync(path.join(__dirname, 'results.json'), 'utf-8'),
);

it('should use the worker of the root compiler in child compilers', () => {
  expect(results).toEqual({ isChild: true, sameWorker: true, sum: 3 });
});
