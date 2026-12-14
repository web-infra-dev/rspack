import assert from 'node:assert/strict';
import { IncomingMessage, ServerResponse } from 'node:http';
import { Socket } from 'node:net';
import { defineConfig, definePlugin } from '@rspack/cli';

const proxyPrefix = 'lazy-compilation-proxy|';
let activationRequested = false;

export default defineConfig({
  mode: 'development',
  lazyCompilation: { entries: false },
  plugins: [
    definePlugin({
      apply(compiler) {
        const trigger = compiler.rspack.lazyCompilationMiddleware(compiler);

        compiler.hooks.afterEmit.tapPromise(
          'ActivateLazyImport',
          async (compilation) => {
            const ids = Array.from(compilation.modules, (module) =>
              module.identifier(),
            );
            const proxy = ids.find((id) => id.startsWith(proxyPrefix));
            assert.ok(proxy);
            const pageId = proxy.slice(proxyPrefix.length);

            if (activationRequested) {
              expect(ids).toContain(pageId);
              return;
            }

            expect(ids).not.toContain(pageId);
            activationRequested = true;
            const req = Object.assign(new IncomingMessage(new Socket()), {
              method: 'POST',
              url: '/_rspack/lazy/trigger',
              body: proxy,
            });
            await trigger(req, new ServerResponse(req), () => {});
            compilation.hooks.needAdditionalPass.tap(
              'ActivateLazyImport',
              () => true,
            );
          },
        );
      },
    }),
  ],
});
