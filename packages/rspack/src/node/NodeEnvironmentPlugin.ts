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
import nodeProcess from 'node:process';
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

const nodeOutputFileSystem: OutputFileSystem = fs;
const originalOutputMethods = (
  [
    'writeFile',
    'unlink',
    'mkdir',
    'rmdir',
    'readdir',
    'readFile',
    'stat',
    'lstat',
    'chmod',
    'join',
    'dirname',
  ] as const
).map((method) => [method, nodeOutputFileSystem[method]] as const);

export function getOutputFileSystemForBinding(compiler: Compiler) {
  const { outputFileSystem, options } = compiler;
  const nativeOutputFileSystem = binding.nativeOutputFileSystem;
  if (
    nativeOutputFileSystem !== undefined &&
    !nodeProcess.permission &&
    (options.mode === 'production' || !options.mode) &&
    outputFileSystem === nodeOutputFileSystem &&
    originalOutputMethods.every(
      ([name, method]) => nodeOutputFileSystem[name] === method,
    )
  ) {
    return nativeOutputFileSystem;
  }
  return ThreadsafeOutputNodeFS.__to_binding(outputFileSystem ?? undefined);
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
    compiler.outputFileSystem = nodeOutputFileSystem;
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
