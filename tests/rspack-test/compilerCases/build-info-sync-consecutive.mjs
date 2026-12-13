import fs from 'node:fs';
import path from 'node:path';
import { experiments } from '@rspack/core';
import { createFsFromVolume, Volume } from 'memfs';

const runCompiler = (compiler) =>
  new Promise((resolve, reject) => {
    compiler.run((err, stats) => {
      if (err) {
        reject(err);
      } else if (stats?.hasErrors()) {
        reject(new Error(stats.toString()));
      } else {
        resolve(stats);
      }
    });
  });

let entryFile = '';
let observedDirectives = [];
let savedBuildInfo;

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description:
    'resyncs Rust BuildInfo extras across consecutive non-incremental runs on the same compiler',
  options(context) {
    entryFile = context.getDist('build-info-sync-entry.js');
    fs.mkdirSync(path.dirname(entryFile), { recursive: true });
    fs.writeFileSync(entryFile, "'use client';\nexport const value = 1;\n");
    observedDirectives = [];
    savedBuildInfo = undefined;
    return {
      entry: entryFile,
      cache: false,
      experiments: {
        incremental: false,
      },
      output: {
        path: '/directory',
      },
      plugins: [new experiments.RslibPlugin()],
    };
  },
  async compiler(_context, compiler) {
    const { NormalModule } = compiler.rspack;
    compiler.outputFileSystem = createFsFromVolume(new Volume());

    compiler.hooks.compilation.tap('BuildInfoConsecutiveSync', (compilation) => {
      compilation.hooks.finishModules.tap(
        'BuildInfoConsecutiveSync',
        (modules) => {
          // Read through the saved Proxy reference BEFORE crossing the module binding.
          const viaSavedBeforeModules = savedBuildInfo?.react_directives;
          const entryModule = [...modules].find(
            (m) => m instanceof NormalModule && m.resource === entryFile,
          );
          expect(entryModule).toBeDefined();
          const { buildInfo } = entryModule;
          if (savedBuildInfo) {
            expect(buildInfo).toBe(savedBuildInfo);
          } else {
            savedBuildInfo = buildInfo;
          }
          observedDirectives.push({
            viaSaved: viaSavedBeforeModules,
            viaGetter: buildInfo.react_directives,
          });
        },
      );
    });
  },
  async build(_context, compiler) {
    await runCompiler(compiler);

    fs.writeFileSync(entryFile, "'use server';\nexport const value = 2;\n");
    await runCompiler(compiler);

    fs.writeFileSync(entryFile, 'export const value = 3;\n');
    await runCompiler(compiler);
  },
  async check() {
    expect(observedDirectives).toEqual([
      { viaSaved: undefined, viaGetter: ['"use client"'] },
      { viaSaved: ['"use server"'], viaGetter: ['"use server"'] },
      { viaSaved: undefined, viaGetter: undefined },
    ]);
  },
};
