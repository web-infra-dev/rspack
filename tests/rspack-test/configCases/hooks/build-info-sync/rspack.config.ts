import { defineConfig } from '@rspack/cli';
import { type Compiler, experiments } from '@rspack/core';

const { RslibPlugin } = experiments;

export default defineConfig({
  context: import.meta.dirname,
  plugins: [
    new RslibPlugin(),
    {
      apply(compiler: Compiler) {
        const { NormalModule } = compiler.rspack;
        let savedBuildInfo: Record<string, any> | undefined;
        let checkedFinishMake = false;

        compiler.hooks.compilation.tap('BuildInfoSyncPlugin', (compilation) => {
          compilation.hooks.buildModule.tap('BuildInfoSyncPlugin', (module) => {
            if (
              module instanceof NormalModule &&
              module.resource?.endsWith('entry.js')
            ) {
              savedBuildInfo = module.buildInfo;
              savedBuildInfo.fromBuildModule = 'hook';
              savedBuildInfo.helper = () => 'kept';
            }
          });
        });

        compiler.hooks.finishMake.tap('BuildInfoSyncPlugin', (compilation) => {
          checkedFinishMake = true;
          const entryModule = [...compilation.modules].find(
            (m) =>
              m instanceof NormalModule && m.resource?.endsWith('entry.js'),
          )!;
          if (savedBuildInfo) {
            expect(savedBuildInfo.hashbang).toBe('#!/usr/bin/env node');
            expect(savedBuildInfo.react_directives).toEqual(['"use client"']);
            expect(savedBuildInfo.fromBuildModule).toBe('hook');
            expect(savedBuildInfo.helper()).toBe('kept');
          }

          const { buildInfo } = entryModule;
          expect(buildInfo.hashbang).toBe('#!/usr/bin/env node');
          expect(buildInfo.react_directives).toEqual(['"use client"']);
          if (savedBuildInfo) {
            expect(buildInfo).toBe(savedBuildInfo);
          }
        });

        compiler.hooks.done.tap('BuildInfoSyncPlugin', () => {
          expect(checkedFinishMake).toBe(true);
        });
      },
    },
  ],
});
