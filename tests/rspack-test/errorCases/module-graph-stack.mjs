import assert from 'node:assert/strict';
import {
  assertPluginStack,
  moduleGraphUnavailable,
} from '../fixtures/module-graph-stack.mjs';

let originalStack;

/** @type {import('@rspack/test-tools').TErrorCaseConfig} */
export default {
  description:
    'should preserve the original make error stack in the compiler callback',
  options() {
    return { entry: '../a.js' };
  },
  compiler(_, compiler) {
    compiler.hooks.thisCompilation.tap('ModuleGraphStack', (compilation) => {
      compilation.hooks.buildModule.tap(
        'ModuleGraphStack',
        function readIssuerDuringMake(module) {
          try {
            compilation.moduleGraph.getIssuer(module);
          } catch (error) {
            originalStack = error.stack;
            throw error;
          }
        },
      );
    });
  },
  check({ errors }) {
    assert.equal(errors.length, 1);
    const [error] = errors;
    assertPluginStack(
      error,
      'ModuleGraph.getIssuer',
      'readIssuerDuringMake',
      import.meta.filename,
    );
    assert.equal(
      error.message.split('\n', 1)[0].trim(),
      `× Error: ${moduleGraphUnavailable}`,
    );
    assert.equal(error.stack, originalStack);
  },
};
