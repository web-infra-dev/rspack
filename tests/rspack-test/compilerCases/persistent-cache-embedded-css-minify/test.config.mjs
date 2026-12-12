import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import vm from 'node:vm';
import { rspack } from '@rspack/core';
import {
  closeCompiler,
  runCompiler,
} from '@rspack/test-tools/helper/lifecycle';

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description:
    'should invalidate persistent cache and module hash when embedded CSS minimizer options change',
  async run() {
    const tempDir = fs.mkdtempSync(
      path.join(os.tmpdir(), 'rspack-persistent-cache-embedded-css-minify-'),
    );
    const cacheDir = path.join(tempDir, '.cache');
    const outputDir = path.join(tempDir, 'output');
    const stylePath = path.join(import.meta.dirname, 'style.css');

    async function build(optimization) {
      let styleBuilds = 0;
      const compiler = rspack({
        context: import.meta.dirname,
        entry: './index.js',
        mode: 'development',
        target: 'node',
        devtool: false,
        incremental: false,
        cache: {
          type: 'persistent',
          buildDependencies: [import.meta.filename],
          storage: { type: 'filesystem', location: cacheDir },
        },
        optimization: {
          concatenateModules: false,
          ...optimization,
        },
        module: {
          rules: [
            {
              test: /\.css$/,
              type: 'css/auto',
              parser: { exportType: 'text' },
            },
          ],
        },
        output: {
          path: outputDir,
          filename: 'main.[contenthash].js',
          library: { type: 'commonjs2' },
          clean: true,
        },
        plugins: [
          {
            apply(c) {
              c.hooks.compilation.tap('TrackStyleBuild', (compilation) => {
                compilation.hooks.buildModule.tap('TrackStyleBuild', (m) => {
                  if (m.resource === stylePath) styleBuilds++;
                });
              });
            },
          },
        ],
      });

      try {
        const stats = await runCompiler(compiler);
        expect(stats.toJson({ all: false, errors: true }).errors).toEqual([]);
        const files = fs.readdirSync(outputDir).filter((f) => f.endsWith('.js'));
        expect(files).toHaveLength(1);
        const filename = files[0];
        const code = fs.readFileSync(path.join(outputDir, filename), 'utf8');
        const mod = { exports: {} };
        vm.runInNewContext(code, { module: mod, exports: mod.exports });
        return {
          filename,
          hash: stats.compilation.fullHash,
          text: mod.exports.default,
          styleBuilds,
        };
      } finally {
        await closeCompiler(compiler);
      }
    }

    try {
      const first = await build({
        minimize: true,
        minimizer: [
          new rspack.LightningCssMinimizerRspackPlugin({
            minimizerOptions: { unusedSymbols: [] },
          }),
        ],
      });
      expect(first.text).toBe('.keep{color:red}.removable{margin:10px}');
      expect(first.styleBuilds).toBe(1);

      // Same options: persistent cache is reused and output/hash match.
      const warm = await build({
        minimize: true,
        minimizer: [
          new rspack.LightningCssMinimizerRspackPlugin({
            minimizerOptions: { unusedSymbols: [] },
          }),
        ],
      });
      expect(warm.text).toBe(first.text);
      expect(warm.filename).toBe(first.filename);
      expect(warm.hash).toBe(first.hash);
      expect(warm.styleBuilds).toBe(0);

      // Changed minimizerOptions: embeddedSourceHash invalidates cached codegen
      // and updates the emitted content hash.
      const pruned = await build({
        minimize: true,
        minimizer: [
          new rspack.LightningCssMinimizerRspackPlugin({
            minimizerOptions: { unusedSymbols: ['removable'] },
          }),
        ],
      });
      expect(pruned.text).toBe('.keep{color:red}');
      expect(pruned.filename).not.toBe(first.filename);
      expect(pruned.hash).not.toBe(first.hash);

      // Switching back restores the full minified stylesheet.
      const restored = await build({
        minimize: true,
        minimizer: [
          new rspack.LightningCssMinimizerRspackPlugin({
            minimizerOptions: { unusedSymbols: [] },
          }),
        ],
      });
      expect(restored.text).toBe(first.text);
      expect(restored.filename).toBe(first.filename);

      // Disabling minimization produces unminified embedded CSS.
      const unminified = await build({
        minimize: false,
      });
      expect(unminified.text).toContain('color : #ff0000 ;');
      expect(unminified.text).toContain('margin : 10px 10px 10px 10px ;');
      expect(unminified.filename).not.toBe(first.filename);
    } finally {
      fs.rmSync(tempDir, { recursive: true, force: true });
    }
  },
};
