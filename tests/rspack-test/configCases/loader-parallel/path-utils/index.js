import path from 'node:path';
import result from './resource';

it('should use the supplied directory for each path conversion in a worker', () => {
  expect(result.parallel).toBe(true);
  expect(result.relative).toEqual(['./resource.js', '../resource.js']);
  expect(result.absolute).toEqual([
    path.join(result.context, 'resource.js'),
    path.join(result.context, 'nested', 'resource.js'),
  ]);
});
