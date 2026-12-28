import { defineConfig, definePlugin } from '@rspack/cli';
import { experiments, NormalModule } from '@rspack/core';

const name = 'BuildOwnerIssuer';
const requests = Array.from(
  { length: 16 },
  (_, i) => `require('./shared.js?${i}')`,
);
const exportModules = `module.exports = [${requests.join(',')}];`;

export default defineConfig({
  plugins: [
    new experiments.VirtualModulesPlugin({
      // A larger dependency group can take longer to publish after claiming a build.
      'a.js': requests.map((r) => `${r};`.repeat(128)).join('') + exportModules,
      'b.js': exportModules,
    }),
    definePlugin((compiler) => {
      compiler.hooks.compilation.tap(
        name,
        (compilation, { normalModuleFactory }) => {
          const pending = new Map<string, () => void>();
          normalModuleFactory.hooks.afterResolve.tapPromise(
            name,
            async ({ request, createData, contextInfo }) => {
              if (!request.startsWith('./shared.js?') || !createData) return;
              // Tag each factory result with its parent without changing the module ID.
              createData.userRequest = `${contextInfo.issuer}!${createData.resource}`;

              // Release both factories together without assuming which one wins.
              const release = pending.get(request);
              if (release) {
                pending.delete(request);
                release();
              } else {
                await new Promise<void>((resolve) =>
                  pending.set(request, resolve),
                );
              }
            },
          );

          compilation.hooks.finishModules.tap(name, () => {
            const graph = compilation.moduleGraph;
            let checked = 0;
            for (const module of compilation.modules) {
              if (
                !(module instanceof NormalModule) ||
                !module.rawRequest.startsWith('./shared.js?')
              ) {
                continue;
              }
              const issuer = graph.getIssuer(module) as NormalModule;
              expect(issuer).toBeInstanceOf(NormalModule);
              expect(module.userRequest).toBe(
                `${issuer.resource}!${module.resource}`,
              );
              checked++;
            }
            expect(checked).toBe(requests.length);
          });
        },
      );
    }),
  ],
});
