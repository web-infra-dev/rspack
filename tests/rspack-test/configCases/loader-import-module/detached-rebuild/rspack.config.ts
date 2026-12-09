import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import {
  type Compilation,
  type Compiler,
  type Module,
  NormalModule,
} from '@rspack/core';

const ROUNDS = 20;

interface RoundState {
  phase: 'detach' | 'clean';
  delayedStarted: Promise<void>;
  onDelayedStarted: () => void;
  releaseDelayed: Promise<void>;
  onReleaseDelayed: () => void;
}

function createRoundState(): RoundState {
  let onDelayedStarted!: () => void;
  let onReleaseDelayed!: () => void;
  const delayedStarted = new Promise<void>((resolve) => {
    onDelayedStarted = resolve;
  });
  const releaseDelayed = new Promise<void>((resolve) => {
    onReleaseDelayed = resolve;
  });
  return {
    phase: 'detach',
    delayedStarted,
    onDelayedStarted,
    releaseDelayed,
    onReleaseDelayed,
  };
}

function rebuildModule(compilation: Compilation, module: Module) {
  return new Promise<Module | null>((resolve, reject) => {
    compilation.rebuildModule(module, (err, rebuilt) => {
      if (err) {
        reject(err);
      } else {
        resolve(rebuilt ?? null);
      }
    });
  });
}

class DetachedImportRebuildPlugin {
  apply(compiler: Compiler) {
    const states = new WeakMap<Compilation, Map<number, RoundState>>();

    compiler.hooks.thisCompilation.tap(
      'DetachedImportRebuildPlugin',
      (compilation) => {
        const rounds = new Map<number, RoundState>();
        states.set(compilation, rounds);

        NormalModule.getCompilationHooks(compilation).loader.tap(
          'DetachedImportRebuildPlugin',
          (loaderContext) => {
            (
              loaderContext as typeof loaderContext & {
                detachedImportState?: Map<number, RoundState>;
              }
            ).detachedImportState = rounds;
          },
        );
      },
    );

    compiler.hooks.finishMake.tapPromise(
      'DetachedImportRebuildPlugin',
      async (compilation) => {
        const rounds = states.get(compilation)!;
        const targets = new Map<number, NormalModule>();
        for (const mod of compilation.modules) {
          if (!(mod instanceof NormalModule)) {
            continue;
          }
          const [resourcePath, query] = (mod.resource || '').split('?');
          if (
            path.basename(resourcePath) === 'target.js' &&
            query !== undefined
          ) {
            targets.set(Number(query), mod);
          }
        }
        expect(targets.size).toBe(ROUNDS);

        for (let round = 0; round < ROUNDS; round++) {
          const target = targets.get(round)!;
          const roundState = createRoundState();
          rounds.set(round, roundState);

          await rebuildModule(compilation, target);

          roundState.phase = 'clean';
          const pendingRebuild = rebuildModule(compilation, target);
          await new Promise((resolve) => setTimeout(resolve, 10));
          roundState.onReleaseDelayed();
          await pendingRebuild;
        }
      },
    );

    compiler.hooks.done.tap('DetachedImportRebuildPlugin', (stats) => {
      const staleAssets = stats.compilation
        .getAssets()
        .map((asset) => asset.name)
        .filter((name) => name.startsWith('stale-'));
      expect(staleAssets).toEqual([]);
    });
  }
}

export default defineConfig({
  entry: './index.js',
  module: {
    rules: [
      {
        test: /target\.js$/,
        use: './detached-import-loader.cjs',
      },
    ],
  },
  plugins: [new DetachedImportRebuildPlugin()],
});
