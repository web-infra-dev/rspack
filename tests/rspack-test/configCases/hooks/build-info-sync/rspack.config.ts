import { defineConfig } from '@rspack/cli';
import { type Compiler, experiments } from '@rspack/core';

const { RslibPlugin } = experiments;

function createSyncCheckPlugin(checkInSucceedModule: boolean) {
  return {
    apply(compiler: Compiler) {
      const { NormalModule } = compiler.rspack;
      let builtEntry = false;
      let savedBuildInfo: Record<string, any> | undefined;
      let savedUnchangedObj: { preserved: boolean } | undefined;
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
            savedUnchangedObj = { preserved: true };
            savedBuildInfo.fromBuildModule = 'hook';
            savedBuildInfo.unchangedObj = savedUnchangedObj;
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
                expect(savedBuildInfo?.unchangedObj).toBe(savedUnchangedObj);
                expect(savedBuildInfo?.helper?.()).toBe('kept');
              }
            },
          );
        }
      });

      compiler.hooks.finishMake.tap('BuildInfoSyncPlugin', (compilation) => {
        if (builtEntry) {
          // Read through the saved Proxy reference BEFORE touching `compilation.modules`
          // or `module.buildInfo`, even when `succeedModule` was not tapped.
          expect(savedBuildInfo?.hashbang).toBe('#!/usr/bin/env node');
          expect(savedBuildInfo?.react_directives).toEqual(['"use client"']);
          expect('hashbang' in savedBuildInfo!).toBe(true);
          expect(Object.keys(savedBuildInfo!)).toContain('hashbang');
          expect(savedBuildInfo?.fromBuildModule).toBe('hook');
          expect(savedBuildInfo?.unchangedObj).toBe(savedUnchangedObj);
          expect(savedBuildInfo?.helper?.()).toBe('kept');
        }
        const entryModule = [...compilation.modules].find(
          (m) => m instanceof NormalModule && m.resource?.endsWith('entry.js'),
        )!;
        const { buildInfo } = entryModule;
        checkedFinishMake = true;
        expect(buildInfo.hashbang).toBe('#!/usr/bin/env node');
        expect(buildInfo.react_directives).toEqual(['"use client"']);
        if (builtEntry) {
          expect(buildInfo).toBe(savedBuildInfo);
          expect(buildInfo.fromBuildModule).toBe('hook');
          expect(buildInfo.unchangedObj).toBe(savedUnchangedObj);
          expect(buildInfo.helper()).toBe('kept');
          if (checkInSucceedModule) {
            expect(checkedSucceedModule).toBe(true);
          }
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
