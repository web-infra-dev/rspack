import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { NormalModule } from '@rspack/core';

const targetPath = path.join(import.meta.dirname, 'target.js');
const targetMultiPath = path.join(import.meta.dirname, 'target-multi.js');
const myLoaderPath = path.join(import.meta.dirname, 'my-loader.cjs');
const expectedMultiUserRequest = `${myLoaderPath}!${targetMultiPath}`;

function createConfig(
  entry: string,
  forceInlineFirst: boolean,
  outputName: string,
) {
  return {
    entry,
    output: {
      filename: outputName,
    },
    optimization: {
      moduleIds: 'named' as const,
    },
    module: {
      rules: [
        {
          test: /target(?:-multi)?\.js$/,
          use: ['./my-loader.cjs'],
        },
        {
          test: /target-multi\.js$/,
          enforce: 'pre' as const,
          use: ['./pre-loader.cjs'],
        },
      ],
    },
    plugins: [
      definePlugin((compiler) => {
        compiler.hooks.compilation.tap(
          'DeterministicUserRequest',
          (compilation, { normalModuleFactory }) => {
            let releasePlain: (() => void) | undefined;
            const plainGate = new Promise<void>((resolve) => {
              releasePlain = resolve;
            });
            let releaseSingleInline: (() => void) | undefined;
            const singleInlineGate = new Promise<void>((resolve) => {
              releaseSingleInline = resolve;
            });

            if (forceInlineFirst) {
              // Hold the canonical requests until the non-canonical inline requests
              // have claimed and built the modules, forcing post-build reconciliation.
              normalModuleFactory.hooks.afterResolve.tapPromise(
                'DeterministicUserRequest',
                async ({ request }) => {
                  if (request === './target.js') {
                    await plainGate;
                  } else if (request === '!./my-loader.cjs!./target-multi.js') {
                    await singleInlineGate;
                  }
                },
              );

              compilation.hooks.buildModule.tap(
                'DeterministicUserRequest',
                (module) => {
                  if (!(module instanceof NormalModule)) return;
                  // Read userRequest eagerly during buildModule to verify the JS wrapper
                  // refreshes instead of returning a stale cached value after reconciliation.
                  void module.userRequest;
                },
              );

              const releaseIfTarget = (module: unknown) => {
                if (!(module instanceof NormalModule)) return;
                if (module.resource === targetPath) {
                  releasePlain?.();
                } else if (module.resource === targetMultiPath) {
                  releaseSingleInline?.();
                }
              };

              compilation.hooks.succeedModule.tap(
                'DeterministicUserRequest',
                releaseIfTarget,
              );
              compilation.hooks.stillValidModule.tap(
                'DeterministicUserRequest',
                releaseIfTarget,
              );
            }

            compilation.hooks.finishModules.tap(
              'DeterministicUserRequest',
              () => {
                const targetModules = [...compilation.modules].filter(
                  (m): m is NormalModule =>
                    m instanceof NormalModule && m.resource === targetPath,
                );
                expect(targetModules).toHaveLength(1);
                expect(targetModules[0].userRequest).toBe(targetPath);
                expect(targetModules[0].readableIdentifier()).toBe(
                  './target.js',
                );
                expect(
                  targetModules[0].libIdent({ context: compiler.context }),
                ).toBe('./target.js');

                const multiModules = [...compilation.modules].filter(
                  (m): m is NormalModule =>
                    m instanceof NormalModule && m.resource === targetMultiPath,
                );
                expect(multiModules).toHaveLength(1);
                expect(multiModules[0].userRequest).toBe(
                  expectedMultiUserRequest,
                );
                expect(multiModules[0].readableIdentifier()).toBe(
                  './my-loader.cjs!./target-multi.js',
                );
                expect(
                  multiModules[0].libIdent({ context: compiler.context }),
                ).toBe('./my-loader.cjs!./target-multi.js');
              },
            );
          },
        );

        compiler.hooks.done.tap('DeterministicUserRequest', (stats) => {
          const compilation = stats.compilation;
          const targetModule = [...compilation.modules].find(
            (m): m is NormalModule =>
              m instanceof NormalModule && m.resource === targetPath,
          )!;
          const multiModule = [...compilation.modules].find(
            (m): m is NormalModule =>
              m instanceof NormalModule && m.resource === targetMultiPath,
          )!;

          expect(compilation.chunkGraph.getModuleId(targetModule)).toBe(
            './target.js',
          );
          expect(compilation.chunkGraph.getModuleId(multiModule)).toBe(
            './my-loader.cjs!./target-multi.js',
          );

          const json = stats.toJson({
            all: false,
            modules: true,
            ids: true,
            cachedModules: true,
          });
          const targetStat = json.modules?.find(
            (m) => m.identifier === targetModule.identifier(),
          );
          const multiStat = json.modules?.find(
            (m) => m.identifier === multiModule.identifier(),
          );
          expect(targetStat?.name).toBe('./target.js');
          expect(targetStat?.id).toBe('./target.js');
          expect(multiStat?.name).toBe('./my-loader.cjs!./target-multi.js');
          expect(multiStat?.id).toBe('./my-loader.cjs!./target-multi.js');
        });
      }),
    ],
  };
}

export default defineConfig([
  createConfig('./index.js', false, 'bundle0.js'),
  createConfig('./reversed.js', false, 'bundle1.js'),
  createConfig('./index.js', true, 'bundle2.js'),
]);
