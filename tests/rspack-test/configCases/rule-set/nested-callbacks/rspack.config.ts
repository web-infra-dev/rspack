import assert from 'node:assert/strict';
import { defineConfig } from '@rspack/cli';

const calls: string[] = [];
const record =
  (name: string, matches = true) =>
  () => {
    calls.push(name);
    return matches;
  };
const unexpected = () => {
  throw new Error('oneOf continued after a successful alternative');
};

export default defineConfig({
  module: {
    rules: [
      {
        test: /input\.txt$/,
        oneOf: [
          {
            as: '[resource-path].virtual',
            rules: [{ include: record('child') }],
            oneOf: [{ include: record('miss', false) }],
          },
          { include: record('empty'), oneOf: [] },
          {
            test: /\.virtual$/,
            rules: [{ include: record('before') }],
            oneOf: [
              {
                oneOf: [
                  {
                    oneOf: [
                      {
                        include: [record('first', false), record('second')],
                        rules: [{ include: record('after') }],
                      },
                      { include: unexpected },
                    ],
                  },
                  { include: unexpected },
                ],
              },
              { include: unexpected },
            ],
          },
          { include: unexpected },
        ],
      },
      {
        test: /input\.txt\.virtual$/,
        type: 'asset/source',
        include() {
          assert.deepEqual(calls.splice(0), [
            'child',
            'miss',
            'empty',
            'before',
            'first',
            'second',
            'after',
          ]);
          return true;
        },
        as: '[resource-path].done',
      },
      { test: /input\.txt\.virtual$/, include: unexpected },
    ],
  },
});
