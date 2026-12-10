import assert from 'node:assert/strict';
import path from 'node:path';
import { createFsFromVolume, Volume } from 'memfs';

export function createParallelTestCompiler({
  rspack,
  runCompiler,
  threadId,
  tag,
  maxWorkers = 2,
  shouldBlockRpc = () => false,
  onBlockRpc,
}) {
  const outputPath = path.join(import.meta.dirname, 'dist');
  const bridgeLoaderThreads = new Set();

  const compiler = rspack({
    context: import.meta.dirname,
    mode: 'none',
    cache: false,
    entry: './entry.js',
    output: {
      path: outputPath,
      filename: 'main.js',
    },
    module: {
      rules: [
        {
          test: /bridge\.js$/,
          use: [
            {
              loader: './bridge-loader.mjs',
              parallel: { maxWorkers },
              options: {
                tag,
                compilerThreadId: threadId,
              },
            },
          ],
        },
      ],
    },
    plugins: [
      {
        apply(compiler) {
          const { NormalModule } = compiler.rspack;
          compiler.hooks.thisCompilation.tap(
            'WorkerParallelLoader',
            (compilation) => {
              const origGetPath = compilation.getPath.bind(compilation);
              compilation.getPath = (filename, data) => {
                if (typeof filename === 'string' && filename.startsWith('rpc:')) {
                  const [, receivedTag, rawThreadId] = filename.split(':');
                  const loaderThreadId = Number(rawThreadId);
                  assert.equal(receivedTag, tag);
                  bridgeLoaderThreads.add(loaderThreadId);
                  if (shouldBlockRpc()) {
                    onBlockRpc?.(loaderThreadId);
                    const sab = new Int32Array(new SharedArrayBuffer(4));
                    for (;;) {
                      Atomics.wait(sab, 0, 0, 10);
                    }
                  }
                  return `${tag}->${receivedTag}`;
                }
                return origGetPath(filename, data);
              };
            },
          );
          compiler.hooks.finishMake.tap(
            'WorkerParallelLoader',
            (compilation) => {
              const module = [...compilation.modules].find(
                (m) =>
                  m instanceof NormalModule && m.resource?.endsWith('bridge.js'),
              );
              assert.ok(module, 'expected bridge.js NormalModule');
              const { workerTag } = module.buildInfo;
              assert.equal(typeof workerTag, 'string');
              assert.ok(
                workerTag.startsWith(`${tag}:`),
                `unexpected workerTag: ${workerTag}`,
              );
              const loaderThreadId = Number(workerTag.slice(tag.length + 1));
              assert.ok(Number.isInteger(loaderThreadId));
              assert.notEqual(loaderThreadId, threadId);
              assert.ok(bridgeLoaderThreads.has(loaderThreadId));
            },
          );
        },
      },
    ],
  });

  const volume = new Volume();
  compiler.outputFileSystem = createFsFromVolume(volume);

  async function build() {
    bridgeLoaderThreads.clear();
    const stats = await runCompiler(compiler);
    assert.equal(
      stats.hasErrors(),
      false,
      stats.toString({ all: false, errors: true }),
    );
    const bundle = volume.readFileSync(path.join(outputPath, 'main.js'), 'utf8');
    assert.ok(
      bundle.includes(`"formatted":${JSON.stringify(`${tag}->${tag}`)}`),
      `missing bridge formatted payload for ${tag}`,
    );
    const bridgeMatches = [
      ...bundle.matchAll(/"kind":"bridge"[^}]*"loaderThreadId":(\d+)/g),
    ];
    assert.ok(bridgeMatches.length >= 1, 'expected bridge loaderThreadId');
    const observed = new Set();
    for (const match of bridgeMatches) {
      const loaderThreadId = Number(match[1]);
      assert.notEqual(loaderThreadId, threadId);
      observed.add(loaderThreadId);
    }
    return {
      compilerThreadId: threadId,
      loaderThreadIds: [...observed],
    };
  }

  return { compiler, build };
}
