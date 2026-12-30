import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
export default [
  {
    name: 'wasmtime',
    description:
      'restores wasmtime code before relinking and repairs corrupt entries',
    skip: process.platform === 'win32' || !!process.env.WASM,
    run() {
      const root = fs.mkdtempSync(path.join(os.tmpdir(), 'swc-next-cache-'));
      const plugin = path.join(root, 'plugin.wasm');
      const directory = path.join(root, 'plugins/swc-next');
      function build(message = 'SWC Next cache test') {
        execFileSync(
          process.execPath,
          [path.join(import.meta.dirname, 'run.mjs'), root, message],
          { timeout: 20_000 },
        );
      }

      try {
        fs.copyFileSync(
          path.resolve(
            import.meta.dirname,
            '../../configCases/builtin-swc-loader/swc-next-wasm-plugin/plugin.wasm',
          ),
          plugin,
        );
        build();
        const entries = fs.readdirSync(directory);
        assert.equal(entries.length, 1);
        const file = path.join(directory, entries[0]);
        // Wasmtime only writes on a miss. A hit must leave the entry untouched.
        fs.utimesSync(file, 1, 1);
        build('updated plugin options');
        assert.equal(fs.statSync(file).mtimeMs, 1000);

        const bytes = fs.readFileSync(file);
        bytes[bytes.length - 1] ^= 1;
        fs.writeFileSync(file, bytes);
        build();
        assert.notDeepEqual(fs.readFileSync(file), bytes);
        build();

        // A custom section changes the input bytes but not the linked program.
        // This must miss even though the plugin path and exports are unchanged.
        fs.appendFileSync(plugin, Buffer.from([0, 2, 1, 97]));
        build();
        build();
        assert.equal(fs.readdirSync(directory).length, 2);
      } finally {
        fs.rmSync(root, { recursive: true, force: true });
      }
    },
  },
];
