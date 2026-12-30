const fs = require('fs');
const path = require('path');

const results = JSON.parse(
  fs.readFileSync(path.join(__dirname, 'results.json'), 'utf-8'),
);
const context = require.context('./modules', false, /\.js$/);

it('should run parallel loaders and worker calls on the same threads', () => {
  const modules = context.keys().map((key) => context(key));

  expect(modules).toHaveLength(8);
  for (const { isMainThread } of modules) {
    expect(isMainThread).toBe(false);
  }
  expect(results).toEqual(
    Array.from({ length: 64 }, (_, i) => ({ isMainThread: false, value: i })),
  );
});
