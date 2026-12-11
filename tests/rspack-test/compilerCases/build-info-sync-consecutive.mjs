import fs from 'node:fs';
import path from 'node:path';
import { experiments } from '@rspack/core';
import { createFsFromVolume, Volume } from 'memfs';

const runCompiler = (compiler) =>
  new Promise((resolve, reject) => {
    compiler.run((err, stats) => {
      if (err) {
        reject(err);
        return;
      }
      if (stats?.hasErrors()) {
        reject(new Error(stats.toString()));
        return;
      }
      resolve(stats);
    });
  });

let entryFile = '';
let observedDirectives = [];
let observedHashbangs = [];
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
    observedHashbangs = [];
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
          if (savedBuildInfo) {
            observedDirectives.push({
              viaSaved: savedBuildInfo.react_directives,
            });
          }
          const entryModule = [...modules].find(
            (m) => m instanceof NormalModule && m.resource === entryFile,
          );
          expect(entryModule).toBeDefined();
          const { buildInfo } = entryModule;
          if (!savedBuildInfo) {
            savedBuildInfo = buildInfo;
            observedDirectives.push({ viaSaved: undefined });
          } else {
            expect(buildInfo).toBe(savedBuildInfo);
          }
          observedDirectives.at(-1).viaGetter = buildInfo.react_directives;
          observedHashbangs.push(buildInfo.hashbang);
        },
      );
    });
  },
  async build(_context, compiler) {
    // Round 1: only 'use client'
    await runCompiler(compiler);

    // Round 2: only 'use server'
    fs.writeFileSync(entryFile, "'use server';\nexport const value = 2;\n");
    await runCompiler(compiler);

    // Round 3: directive removed (fresh empty BuildInfoExtras)
    fs.writeFileSync(entryFile, 'export const value = 3;\n');
    await runCompiler(compiler);

    // Round 4: both hashbang and directive
    fs.writeFileSync(
      entryFile,
      "#!/usr/bin/env node\n'use client';\nexport const value = 4;\n",
    );
    await runCompiler(compiler);
  },
  async check() {
    expect(observedDirectives).toEqual([
      { viaSaved: undefined, viaGetter: ['"use client"'] },
      { viaSaved: ['"use server"'], viaGetter: ['"use server"'] },
      { viaSaved: undefined, viaGetter: undefined },
      { viaSaved: ['"use client"'], viaGetter: ['"use client"'] },
    ]);
    expect(observedHashbangs).toEqual([
      undefined,
      undefined,
      undefined,
      '#!/usr/bin/env node',
    ]);
  },
};
