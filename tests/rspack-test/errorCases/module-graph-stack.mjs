import assert from 'node:assert/strict';
import path from 'node:path';

let originalStack;

/** @type {import('@rspack/test-tools').TErrorCaseConfig} */
export default {
  description:
    'should preserve the original make error stack in the compiler callback',
  options() {
    return {
      context: path.join(import.meta.dirname, 'module-graph-stack'),
      entry: './index.js',
    };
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
    assert(error instanceof Error);
    const frames = error.stack.split('\n');
    const apiFrame = frames.findIndex((line) =>
      line.startsWith('    at ModuleGraph.getIssuer ('),
    );
    assert(apiFrame > 0, error.stack);
    assert(
      frames
        .slice(apiFrame + 1)
        .some((line) =>
          /^\s+at .*readIssuerDuringMake.*module-graph-stack\.mjs:\d+:\d+\)$/.test(
            line,
          ),
        ),
      error.stack,
    );
    assert.equal(
      error.message.split('\n', 1)[0].trim(),
      '× Error: ModuleGraph is not available during module graph building phase',
    );
    assert.equal(error.stack, originalStack);
  },
};
