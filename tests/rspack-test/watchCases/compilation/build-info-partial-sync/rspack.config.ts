import { defineConfig, definePlugin } from '@rspack/cli';
import { experiments, NormalModule } from '@rspack/core';

const { RslibPlugin } = experiments;

let step = 0;
let cachedBuildInfo: Record<string, unknown> | undefined;

export default defineConfig({
  plugins: [
    new RslibPlugin(),
    definePlugin({
      apply(compiler) {
        compiler.hooks.compilation.tap('TestPlugin', (compilation) => {
          compilation.hooks.finishModules.tap('TestPlugin', (modules) => {
            const dep = Array.from(modules).find(
              (m): m is NormalModule =>
                m instanceof NormalModule && m.rawRequest === './dep',
            );
            expect(dep).toBeDefined();
            if (!dep) {
              return;
            }

            if (step === 0) {
              // Step 0: empty extras (version 0) -> synced_version = Some(0), synced_keys = {}
              cachedBuildInfo = dep.buildInfo;
              expect(cachedBuildInfo.hashbang).toBeUndefined();
              expect(cachedBuildInfo.react_directives).toBeUndefined();
            } else if (step === 1) {
              // Step 1: confirm Rust inserted both `hashbang` and `react_directives`
              // on the rebuilt module without reading through `cachedBuildInfo`.
              expect(dep.buildInfo).not.toBe(cachedBuildInfo);
              expect(dep.buildInfo.hashbang).toBe('#!/usr/bin/env node');
              expect(dep.buildInfo.react_directives).toEqual(['"use client"']);
              // Writing only `hashbang` on the cached wrapper triggers ackOnly
              // partial sync without syncing `react_directives`.
              cachedBuildInfo!.hashbang = '#!/usr/bin/env custom';
            } else if (step === 2) {
              // Step 2: module rebuilds with empty extras (version 0) again.
              // Partial sync in step 1 must have cleared synced_version so stale `hashbang` is removed.
              expect(cachedBuildInfo!.hashbang).toBeUndefined();
              expect('hashbang' in cachedBuildInfo!).toBe(false);
              expect(cachedBuildInfo!.react_directives).toBeUndefined();
              expect(Object.keys(cachedBuildInfo!)).not.toContain('hashbang');
              expect(Object.keys(cachedBuildInfo!)).not.toContain(
                'react_directives',
              );
            }
            step += 1;
          });
        });
      },
    }),
  ],
});
