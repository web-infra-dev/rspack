import { defineConfig } from '@rspack/cli';
import { type Compiler, experiments } from '@rspack/core';

const { RslibPlugin } = experiments;

function createSyncCheckPlugin(checkInSucceedModule: boolean) {
  return {
    apply(compiler: Compiler) {
      const { NormalModule } = compiler.rspack;
      let builtEntry = false;
      let savedBuildInfo: Record<string, any> | undefined;
      let checkedSucceedModule = false;
      let checkedFinishMake = false;

      compiler.hooks.compilation.tap('BuildInfoSyncPlugin', (compilation) => {
        compilation.hooks.buildModule.tap('BuildInfoSyncPlugin', (module) => {
          if (
            module instanceof NormalModule &&
            module.resource?.endsWith('entry.js')
          ) {
            builtEntry = true;
            savedBuildInfo = module.buildInfo;
            savedBuildInfo.fromBuildModule = 'hook';
            savedBuildInfo.helper = () => 'kept';
          }
        });

        if (checkInSucceedModule) {
          compilation.hooks.succeedModule.tap(
            'BuildInfoSyncPlugin',
            (module) => {
              if (
                module instanceof NormalModule &&
                module.resource?.endsWith('entry.js')
              ) {
                checkedSucceedModule = true;
                // Read through the saved reference without accessing `module.buildInfo`.
                expect(savedBuildInfo?.hashbang).toBe('#!/usr/bin/env node');
                expect(savedBuildInfo?.react_directives).toEqual([
                  '"use client"',
                ]);
                expect(savedBuildInfo?.fromBuildModule).toBe('hook');
                expect(savedBuildInfo?.helper?.()).toBe('kept');
              }
            },
          );
        }
      });

      compiler.hooks.finishMake.tap('BuildInfoSyncPlugin', (compilation) => {
        checkedFinishMake = true;
        if (builtEntry) {
          // Read through the saved reference before accessing `compilation.modules` or `module.buildInfo`.
          expect(savedBuildInfo?.hashbang).toBe('#!/usr/bin/env node');
          expect(savedBuildInfo?.react_directives).toEqual(['"use client"']);
          expect(savedBuildInfo?.fromBuildModule).toBe('hook');
          expect(savedBuildInfo?.helper?.()).toBe('kept');
          if (checkInSucceedModule) {
            expect(checkedSucceedModule).toBe(true);
          }
        }

        const entryModule = [...compilation.modules].find(
          (m) => m instanceof NormalModule && m.resource?.endsWith('entry.js'),
        )!;
        const { buildInfo } = entryModule;
        expect(buildInfo.hashbang).toBe('#!/usr/bin/env node');
        expect(buildInfo.react_directives).toEqual(['"use client"']);
        if (builtEntry) {
          expect(buildInfo).toBe(savedBuildInfo);
          expect(buildInfo.fromBuildModule).toBe('hook');
          expect(buildInfo.helper()).toBe('kept');
        }
      });

      compiler.hooks.done.tap('BuildInfoSyncPlugin', () => {
        expect(checkedFinishMake).toBe(true);
      });
    },
  };
}

export default [
  defineConfig({
    context: import.meta.dirname,
    plugins: [new RslibPlugin(), createSyncCheckPlugin(true)],
  }),
  defineConfig({
    context: import.meta.dirname,
    plugins: [new RslibPlugin(), createSyncCheckPlugin(false)],
  }),
];
