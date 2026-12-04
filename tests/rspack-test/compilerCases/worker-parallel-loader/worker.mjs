import assert from 'node:assert/strict';
import { once } from 'node:events';
import path from 'node:path';
import { parentPort, threadId, workerData } from 'node:worker_threads';
import { rspack } from '@rspack/core';
import {
  closeCompiler,
  runCompiler,
} from '@rspack/test-tools/helper/lifecycle';
import { createFsFromVolume, Volume } from 'memfs';

const { tag } = workerData;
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
            parallel: { maxWorkers: 2 },
            options: {
              tag,
              compilerThreadId: threadId,
              format(receivedTag, loaderThreadId) {
                assert.equal(receivedTag, tag);
                bridgeLoaderThreads.add(loaderThreadId);
                return `${tag}->${receivedTag}`;
              },
            },
          },
        ],
      },
      {
        test: /strict\.js$/,
        use: [
          {
            loader: './strict-loader.mjs',
            parallel: 'strict',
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
        compiler.hooks.finishMake.tap('WorkerParallelLoader', (compilation) => {
          const module = [...compilation.modules].find(
            (m) => m instanceof NormalModule && m.resource?.endsWith('bridge.js'),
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
        });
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
  assert.ok(
    bundle.includes(`"kind":"strict","tag":${JSON.stringify(tag)}`),
    `missing strict payload for ${tag}`,
  );
  const bridgeMatches = [
    ...bundle.matchAll(
      /"kind":"bridge"[^}]*"loaderThreadId":(\d+)/g,
    ),
  ];
  const strictMatches = [
    ...bundle.matchAll(
      /"kind":"strict"[^}]*"loaderThreadId":(\d+)/g,
    ),
  ];
  assert.ok(bridgeMatches.length >= 1, 'expected bridge loaderThreadId');
  assert.ok(strictMatches.length >= 1, 'expected strict loaderThreadId');
  const observed = new Set();
  for (const match of [...bridgeMatches, ...strictMatches]) {
    const loaderThreadId = Number(match[1]);
    assert.notEqual(loaderThreadId, threadId);
    observed.add(loaderThreadId);
  }
  return {
    compilerThreadId: threadId,
    loaderThreadIds: [...observed],
  };
}

// Keep a listener installed while builds run: once() removes its own listener,
// and native callbacks alone do not keep the worker event loop alive.
parentPort.on('message', () => {});
try {
  const initial = await build();
  parentPort.postMessage({ type: 'ready', ...initial });
  for (;;) {
    const [command] = await once(parentPort, 'message');
    if (command === 'close') break;
    assert.equal(command, 'build');
    const rebuilt = await build();
    parentPort.postMessage({ type: 'built', ...rebuilt });
  }
} finally {
  await closeCompiler(compiler);
  parentPort.close();
}
