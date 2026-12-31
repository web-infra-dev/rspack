import { run } from '../../utils/test-utils';

it.each(['--node-env', '--nodeEnv'])(
  'should override inherited NODE_ENV with %s before loading the config',
  async (flag) => {
    const { exitCode, stdout } = await run(
      __dirname,
      [flag, 'staging'],
      {},
      { NODE_ENV: 'development' },
    );

    expect(exitCode).toBe(0);
    expect(stdout).toContain('NODE_ENV=staging');
  },
);

it('should preserve inherited NODE_ENV without a flag', async () => {
  const { exitCode, stdout } = await run(
    __dirname,
    [],
    {},
    { NODE_ENV: 'development' },
  );

  expect(exitCode).toBe(0);
  expect(stdout).toContain('NODE_ENV=development');
});
