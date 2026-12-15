import assert from 'node:assert/strict';
import {
  assertPluginStack,
  moduleGraphUnavailable,
} from '../../../fixtures/module-graph-stack.mjs';

const exportsInfoUnavailable =
  'Exports info is not available while a compilation pass is updating it';

function assertGraphError(method, message, fn) {
  assert.throws(fn, (error) => {
    assertPluginStack(error, method, fn.name, import.meta.filename);
    assert.equal(error.message, message);
    return true;
  });
}

export default {
  entry: '../../../fixtures/a.js',
  plugins: [
    (compiler) => {
      let checkedModule = false;
      let entryModule;
      let exportsInfo;
      compiler.hooks.finishMake.tap('ModuleGraphStack', (compilation) => {
        assert(checkedModule);
        const { dependencies, includeDependencies } =
          compilation.entries.get('main');
        assert.deepEqual(includeDependencies, []);
        entryModule = compilation.moduleGraph.getModule(dependencies[0]);
        assert(entryModule);
        exportsInfo = compilation.moduleGraph.getExportsInfo(entryModule);
      });
      compiler.hooks.thisCompilation.tap('ModuleGraphStack', (compilation) => {
        const checkModule = (module) => {
          const { moduleGraph } = compilation;
          assertGraphError(
            'ModuleGraph.getIssuer',
            moduleGraphUnavailable,
            function readIssuerDuringMake() {
              moduleGraph.getIssuer(module);
            },
          );
          assertGraphError(
            'Entries.get',
            moduleGraphUnavailable,
            function readEntryDuringMake() {
              compilation.entries.get('main');
            },
          );
          checkedModule = true;
        };
        compilation.hooks.buildModule.tap('ModuleGraphStack', checkModule);
        compilation.hooks.stillValidModule.tap('ModuleGraphStack', checkModule);

        compilation.hooks.finishModules.tap('ModuleGraphStack', () => {
          assertGraphError(
            'ModuleGraph.isAsync',
            'Module async state is not available while a compilation pass is updating it',
            function readAsyncStateDuringFinishModules() {
              compilation.moduleGraph.isAsync(entryModule);
            },
          );
          assertGraphError(
            'ExportsInfo.isUsed',
            exportsInfoUnavailable,
            function readSavedExportsInfoDuringFinishModules() {
              exportsInfo.isUsed();
            },
          );
          assertGraphError(
            'ModuleGraph.getProvidedExports',
            exportsInfoUnavailable,
            function readProvidedExportsDuringFinishModules() {
              compilation.moduleGraph.getProvidedExports(entryModule);
            },
          );
        });
        compilation.hooks.afterOptimizeModules.tap('ModuleGraphStack', () => {
          assert.doesNotThrow(() =>
            compilation.moduleGraph.getProvidedExports(entryModule),
          );
          assert.doesNotThrow(() => exportsInfo.isUsed());
          assert.equal(compilation.moduleGraph.isAsync(entryModule), false);
        });
      });
    },
  ],
};
