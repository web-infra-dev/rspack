import { defineConfig } from '@rspack/cli';
import fs from 'node:fs';
import path from 'node:path';

export default defineConfig((_env, { testPath }) => {
  // Each runtime mode installs the workspace package under its own test directory.
  const modulesDirectory = path.join(testPath, 'node_modules');
  const junction = path.join(modulesDirectory, 'symlinked-sef');
  if (!fs.existsSync(junction)) {
    fs.mkdirSync(modulesDirectory, { recursive: true });
    fs.symlinkSync(
      path.join(import.meta.dirname, 'package'),
      junction,
      'junction',
    );
  }

  return {
    mode: 'production',
    resolve: {
      modules: [modulesDirectory, 'node_modules'],
    },
    optimization: {
      sideEffects: true,
      usedExports: true,
      providedExports: true,
      concatenateModules: false,
      minimize: false,
    },
  };
});
