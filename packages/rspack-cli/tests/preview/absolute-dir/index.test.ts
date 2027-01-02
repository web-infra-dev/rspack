import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { setTimeout } from 'node:timers/promises';
import { getRandomPort, runAndGetProcess } from '../../utils/test-utils';

const publicDir = path.resolve(__dirname, 'fixtures/public');

it.each([
  ['absolute', publicDir],
  ['relative to the config context', 'public'],
])('serves files from a directory specified as %s', async (_, dir) => {
  const content = await readFile(path.join(publicDir, 'message.txt'), 'utf8');
  const port = await getRandomPort();
  const child = runAndGetProcess(
    __dirname,
    ['preview', dir, '--host', '127.0.0.1', '--port', port.toString()],
    { node: true, timeout: 20_000 },
  );

  try {
    const url = `http://127.0.0.1:${port}/message.txt`;
    const signal = AbortSignal.timeout(15_000);
    let response: Response;
    // Retry connection failures while the server starts. A 404 is a test failure.
    for (;;) {
      try {
        response = await fetch(url, { signal });
        break;
      } catch (error) {
        if (signal.aborted || child.exitCode != null) throw error;
        await setTimeout(100);
      }
    }
    expect(response.status).toBe(200);
    expect(await response.text()).toBe(content);
  } finally {
    child.kill();
    await child;
  }
});
