/**
 * The following code is modified based on
 * https://github.com/webpack/webpack/blob/4b4ca3b/lib/node/NodeEnvironmentPlugin.js
 *
 * MIT Licensed
 * Author Tobias Koppers @sokra
 * Copyright (c) JS Foundation and other contributors
 * https://github.com/webpack/webpack/blob/main/LICENSE
 */
import fs from 'node:fs';
import { createRequire } from 'node:module';
import binding from '@rspack/binding';
// @ts-expect-error we directly import from enhanced-resolve inner js file to improve performance
import CachedInputFileSystem from 'enhanced-resolve/lib/CachedInputFileSystem';

import type { Compiler } from '..';
import type { InfrastructureLogging } from '../config';
import { ThreadsafeOutputNodeFS } from '../FileSystem';
import { createConsoleLogger } from '../logging/createConsoleLogger';
import NativeWatchFileSystem from '../NativeWatchFileSystem';
import type { InputFileSystem, OutputFileSystem } from '../util/fs';
import NodeWatchFileSystem from './NodeWatchFileSystem';
import nodeConsole from './nodeConsole';

function hasPermissionModel() {
  // Process shims can omit permission. Read it from the original process
  // without eagerly initializing the node:process ESM exports.
  const nodeProcess =
    globalThis.process?.getBuiltinModule?.('node:process') ??
    createRequire(import.meta.url)('node:process');
  return Boolean(nodeProcess.permission);
}

export function getOutputFileSystemForBinding(
  outputFileSystem: OutputFileSystem | null | undefined,
) {
  if (outputFileSystem === null) {
    return binding.OutputFileSystemKind.Noop;
  }
  if (outputFileSystem !== undefined) {
    return ThreadsafeOutputNodeFS.__to_binding(outputFileSystem);
  }
  // The generated WASI loaders mark the active binding, including automatic fallback.
  const isWasi =
    '__napiBindingTarget' in binding &&
    binding.__napiBindingTarget === 'wasm32-wasi';
  if (isWasi || hasPermissionModel()) {
    return ThreadsafeOutputNodeFS.__to_binding(fs);
  }
  return binding.OutputFileSystemKind.Native;
}

export interface NodeEnvironmentPluginOptions {
  infrastructureLogging: InfrastructureLogging;
}

export default class NodeEnvironmentPlugin {
  options: NodeEnvironmentPluginOptions;

  constructor(options: NodeEnvironmentPluginOptions) {
    this.options = options;
  }

  apply(compiler: Compiler) {
    const { infrastructureLogging } = this.options;
    compiler.infrastructureLogger = createConsoleLogger({
      level: infrastructureLogging.level || 'info',
      debug: infrastructureLogging.debug || false,
      console:
        infrastructureLogging.console ||
        nodeConsole({
          colors: infrastructureLogging.colors,
          appendOnly: infrastructureLogging.appendOnly,
          stream: infrastructureLogging.stream!,
        }),
    });

    const inputFileSystem: InputFileSystem = new CachedInputFileSystem(
      fs,
      60000,
    );
    compiler.inputFileSystem = inputFileSystem;
    compiler.intermediateFileSystem = null;

    if (compiler.options.experiments.nativeWatcher) {
      compiler.watchFileSystem = new NativeWatchFileSystem(inputFileSystem);
    } else {
      compiler.watchFileSystem = new NodeWatchFileSystem(inputFileSystem);
    }
    compiler.hooks.beforeRun.tap('NodeEnvironmentPlugin', (compiler) => {
      if (compiler.inputFileSystem === inputFileSystem) {
        compiler.fsStartTime = Date.now();
        inputFileSystem.purge?.();
      }
    });
  }
}
