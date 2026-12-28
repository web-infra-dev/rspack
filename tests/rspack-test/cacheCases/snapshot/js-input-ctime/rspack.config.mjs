import fs from 'node:fs';
import path from 'node:path';

const mtime = new Date('2020-01-01T00:00:00Z');
const pluginName = 'JsInputCtime';
let compilerIndex = 0;

export default {
  mode: 'development',
  incremental: false,
  cache: { type: 'persistent' },
  experiments: {
    useInputFileSystem: [/[\\/]file\.js$/],
  },
  plugins: [
    (compiler) => {
      const source = path.join(compiler.context, 'file.js');
      const index = compilerIndex++;
      const ctimeMs = mtime.getTime() + (index < 2 ? 1000 : 2000);
      fs.utimesSync(source, mtime, mtime);
      compiler.inputFileSystem = {
        ...fs,
        stat(filename, callback) {
          fs.stat(filename, (error, stats) => {
            // Use fixed change times so the test does not depend on clock precision.
            if (stats && filename === source) stats.ctimeMs = ctimeMs;
            callback(error, stats);
          });
        },
      };

      const activity = [];
      compiler.hooks.compilation.tap(pluginName, (compilation) => {
        compilation.hooks.buildModule.tap(pluginName, (module) => {
          if (module.resource === source) activity.push('built');
        });
        compilation.hooks.stillValidModule.tap(pluginName, (module) => {
          if (module.resource === source) activity.push('restored');
        });
      });
      compiler.hooks.done.tap(pluginName, () => {
        expect(activity).toEqual([index === 1 ? 'restored' : 'built']);
      });
    },
  ],
};
