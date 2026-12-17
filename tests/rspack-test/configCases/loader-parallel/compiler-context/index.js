it('should expose the same compiler fields in parallel loaders as on the main thread', () => {
  const mainThread = require('./main-thread');
  const worker = require('./worker');

  expect(mainThread.webpackVersion).toEqual(expect.any(String));
  expect(mainThread.rspackVersion).toEqual(expect.any(String));
  expect(worker).toEqual(mainThread);
});
