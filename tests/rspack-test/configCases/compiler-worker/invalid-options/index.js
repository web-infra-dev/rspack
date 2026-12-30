const fs = require('fs');
const path = require('path');

const results = JSON.parse(
  fs.readFileSync(path.join(__dirname, 'results.json'), 'utf-8'),
);

it('should reject invalid paths and options', () => {
  expect(results).toEqual({
    relativePath:
      "TypeError: 'workerPath' must be absolute, got './worker.js'",
    negative: "TypeError: 'numWorkers' must be a non-negative number, got -1",
    notANumber:
      "TypeError: 'numWorkers' must be a non-negative number, got NaN",
    string: "TypeError: 'numWorkers' must be a non-negative number, got 2",
    nullOptions: "TypeError: 'options' must be an object",
    computeWorkerKey:
      "TypeError: compiler.worker() does not support 'computeWorkerKey'",
    taskObject: "TypeError: 'method' must be a non-empty string",
    emptyMethod: "TypeError: 'method' must be a non-empty string",
  });
});
