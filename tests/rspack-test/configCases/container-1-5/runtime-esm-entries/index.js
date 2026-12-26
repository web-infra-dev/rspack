it('shares the aliased bundler runtime with the generated bootstrap', async () => {
  const remote = require('remote');
  await remote.init({});
  const factory = await remote.get('./value');
  factory().checkRuntime();
});
