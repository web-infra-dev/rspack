import {
  BuiltinPluginName,
  type RawRustNativePluginOptions,
} from '@rspack/binding';

import { create } from './base';

export type RustNativePluginOptions = {
  /**
   * Native entries, keyed by output name. The value is the path to the crate's
   * `Cargo.toml`, absolute or relative to `context`.
   */
  entries: Record<string, string | { manifest: string; bin?: string }>;
  /**
   * Build with `--release`.
   * @default true in production mode
   */
  release?: boolean;
  /**
   * Cargo target directory, absolute or relative to `context`.
   */
  targetDir?: string;
  /**
   * @default "cargo"
   */
  cargo?: string;
};

export const RustNativePlugin = create(
  BuiltinPluginName.RustNativePlugin,
  (options: RustNativePluginOptions): RawRustNativePluginOptions => {
    return {
      entries: Object.entries(options.entries).map(([name, entry]) =>
        typeof entry === 'string'
          ? { name, manifest: entry }
          : { name, manifest: entry.manifest, bin: entry.bin },
      ),
      release: options.release,
      targetDir: options.targetDir,
      cargo: options.cargo,
    };
  },
);
