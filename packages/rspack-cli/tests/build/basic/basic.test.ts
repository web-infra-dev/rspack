import { resolve } from 'path';
import { readFile, run, runWatch } from '../../utils/test-utils';

describe('build command', () => {
  it.concurrent('it should work ', async () => {
    const { exitCode, stderr, stdout } = await run(__dirname, [], {}, {}, true);
    expect(exitCode).toBe(0);
    expect(stderr).toBeFalsy();
    expect(stdout).toBeTruthy();
  });
  it.concurrent(
    'should work without command and options (default command)',
    async () => {
      const { exitCode, stderr, stdout } = await run(
        __dirname,
        ['--mode', 'development'],
        {},
        {},
        true,
      );

      expect(exitCode).toBe(0);
      expect(stderr).toBeFalsy();
      expect(stdout).toBeTruthy();
    },
  );
  it.concurrent('should work with configuration return function', async () => {
    const { exitCode, stderr, stdout } = await run(
      __dirname,
      ['--config', './entry.function.mts'],
      {},
      {},
      true,
    );
    expect(exitCode).toBe(0);
    expect(stderr).toBeFalsy();
    expect(stdout).toBeTruthy();
  });
  it.concurrent(
    'should pass env.RSPACK_BUILD and env.RSPACK_BUNDLE for function configuration on build mode',
    async () => {
      const { stdout } = await run(
        __dirname,
        ['--config', './entry.env.mts'],
        {},
        {},
        true,
      );
      expect(stdout).toContain('RSPACK_BUILD=true');
      expect(stdout).toContain('RSPACK_BUNDLE=true');
      expect(stdout).not.toContain('RSPACK_WATCH=true');
    },
  );

  it.concurrent(
    'should pass env.RSPACK_WATCH for function configuration on watch mode',
    async () => {
      const { stdout } = await runWatch(
        __dirname,
        ['--watch', '--config', './entry.env.mts'],
        {
          // `Rspack compiled successfully` or `Rspack compiled with 1 error`
          killString: /rspack compiled/i,
        },
      );
      expect(stdout).not.toContain('RSPACK_BUILD=true');
      expect(stdout).not.toContain('RSPACK_BUNDLE=true');
      expect(stdout).toContain('RSPACK_WATCH=true');
    },
  );
  it.concurrent('should work with configuration return promise', async () => {
    const { exitCode, stderr, stdout } = await run(
      __dirname,
      ['--config', './entry.promise.mts'],
      {},
      {},
      true,
    );
    expect(exitCode).toBe(0);
    expect(stderr).toBeFalsy();
    expect(stdout).toBeTruthy();
  });
  it.concurrent('should work with mjs configuration ', async () => {
    const { exitCode, stderr, stdout } = await run(
      __dirname,
      ['--config', './entry.config.mjs'],
      {},
      {},
      true,
    );
    expect(exitCode).toBe(0);
    expect(stderr).toBeFalsy();
    expect(stdout).toBeTruthy();
  });
  it('should use stats logging defaults', async () => {
    const defaultResult = await run(
      __dirname,
      ['--config', './logging.config.mts'],
      {},
      {},
      true,
    );
    const defaultOutput = `${defaultResult.stdout}${defaultResult.stderr}`;

    expect(defaultResult.exitCode).toBe(0);
    expect(defaultOutput).not.toContain('compilation logger warning');

    const partialStatsResult = await run(
      __dirname,
      ['--config', './logging.config.mts'],
      {},
      { PARTIAL_STATS: 'true' },
      true,
    );
    const partialStatsOutput = `${partialStatsResult.stdout}${partialStatsResult.stderr}`;

    expect(partialStatsResult.exitCode).toBe(0);
    expect(partialStatsOutput).not.toContain('compilation logger warning');

    for (const statsPreset of ['string', 'object']) {
      const presetResult = await run(
        __dirname,
        ['--config', './logging.config.mts'],
        {},
        { STATS_PRESET: statsPreset },
        true,
      );
      const presetOutput = `${presetResult.stdout}${presetResult.stderr}`;

      expect(presetResult.exitCode).toBe(0);
      expect(presetOutput).toContain('compilation logger warning');
    }

    const allStatsResult = await run(
      __dirname,
      ['--config', './logging.config.mts'],
      {},
      { ALL_STATS: 'true' },
      true,
    );
    const allStatsOutput = `${allStatsResult.stdout}${allStatsResult.stderr}`;

    expect(allStatsResult.exitCode).toBe(0);
    expect(allStatsOutput).toContain('compilation logger warning');

    const explicitResult = await run(
      __dirname,
      ['--config', './logging.config.mts'],
      {},
      { EXPLICIT_LOGGING: 'true' },
      true,
    );
    const explicitOutput = `${explicitResult.stdout}${explicitResult.stderr}`;

    expect(explicitResult.exitCode).toBe(0);
    expect(explicitOutput).toContain('compilation logger warning');
  });
  it('entry option should have higher priority than config', async () => {
    const { exitCode, stderr, stdout } = await run(
      __dirname,
      [
        '--entry',
        './src/other.js',
        '--config',
        './entry.config.mts',
        '--output-path',
        'dist/priority',
      ],
      {},
      {},
      true,
    );
    const mainJs = await readFile(
      resolve(__dirname, 'dist/priority/main.js'),
      'utf-8',
    );

    expect(exitCode).toBe(0);
    expect(stderr).toBeFalsy();
    expect(stdout).toBeTruthy();
    expect(mainJs).toContain('other');
    expect(mainJs).not.toContain('CONFIG');
  });

  it('should bundle every repeated entry option in order', async () => {
    const { exitCode, stderr, stdout } = await run(
      __dirname,
      [
        '--entry',
        './src/other.js',
        '--entry',
        './src/entry.js',
        '--output-path',
        'dist/multiple-entries',
      ],
      {},
      {},
      true,
    );
    const mainJs = await readFile(
      resolve(__dirname, 'dist/multiple-entries/main.js'),
      'utf-8',
    );

    expect(exitCode).toBe(0);
    expect(stderr).toBeFalsy();
    expect(stdout).toBeTruthy();
    expect(mainJs).toMatch(/other[\s\S]*CONFIG/);
  });

  it.each(['-o', '--output-path', '--outputPath'])(
    'output-path option %s should have higher priority than config',
    async (command) => {
      const { exitCode, stderr, stdout } = await run(
        __dirname,
        [command, 'dist/public', '--config', './entry.config.mts'],
        {},
        {},
        true,
      );
      const mainJs = await readFile(
        resolve(__dirname, 'dist/public/main.js'),
        'utf-8',
      );

      expect(exitCode).toBe(0);
      expect(stderr).toBeFalsy();
      expect(stdout).toBeTruthy();
      expect(mainJs).toContain('CONFIG');
    },
  );

  it.each([
    ['-d', 'eval-source-map'],
    ['--devtool', 'eval-source-map'],
    ['-d', ''],
    ['--devtool', ''],
    ['-d', 'false'],
    ['--devtool', 'false'],
  ])(
    'devtool option %s should have higher priority than config',
    async (command, option) => {
      const { exitCode, stderr, stdout } = await run(
        __dirname,
        [command, option, '--config', './entry.config.mts'],
        {},
        {},
        true,
      );

      const mainJs = await readFile(
        resolve(__dirname, 'dist/main.js'),
        'utf-8',
      );

      expect(exitCode).toBe(0);
      expect(stderr).toBeFalsy();
      expect(stdout).toBeTruthy();
      expect(mainJs).toContain('CONFIG');
    },
  );
});
