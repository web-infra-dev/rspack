import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import type { RspackOptions } from '@rspack/core';

interface TestCase {
  usedExports: string[];
  expect: Record<string, string[] | boolean>;
  name?: string;
}

const conservativeExpectations: Record<string, string[] | boolean> = {
  './two-level': ['nested'],
  './named': ['namedObj'],
  './dynamic': true,
  './cjs-star-bridge': ['fromCjsStarBridge'],
};

const testCases: Record<string, TestCase> = {
  nothing: {
    usedExports: [],
    expect: {
      './internal': [],
      ...conservativeExpectations,
    },
  },
  directA: {
    usedExports: ['directA'],
    expect: {
      './internal': ['directA'],
      ...conservativeExpectations,
    },
  },
  computed: {
    usedExports: ['computedStr', 'computedTpl'],
    expect: {
      './internal': ['computedStr', 'computedTpl'],
      ...conservativeExpectations,
    },
  },
  pureWrapped: {
    usedExports: ['pureWrapped'],
    expect: {
      './internal': ['pureWrapped'],
      ...conservativeExpectations,
    },
  },
  useLocal: {
    usedExports: ['useLocal'],
    expect: {
      './internal': ['localBinding'],
      ...conservativeExpectations,
    },
  },
  defaultExport: {
    usedExports: ['default'],
    expect: {
      './internal': ['defaultExport'],
      ...conservativeExpectations,
    },
  },
};

const configs: RspackOptions[] = [];
for (const name of Object.keys(testCases)) {
  const testCase = testCases[name];
  testCase.name = name;
  const entry = `../_helpers/entryLoader.mjs?${JSON.stringify(testCase)}!`;
  const alias: Record<string, string> = {};
  let i = 0;
  for (const file of Object.keys(testCase.expect)) {
    const targetFile =
      file === './cjs-star-bridge'
        ? path.join(import.meta.dirname, '../_helpers/inner-file.js')
        : path.join(import.meta.dirname, 'esm-target.js');
    alias[file] = `${targetFile}?${i++}`;
  }
  configs.push({
    name: `${name} without module concatenation`,
    mode: 'production',
    entry,
    resolve: { alias },
    optimization: {
      concatenateModules: false,
    },
  });
  configs.push({
    name: `${name} with module concatenation`,
    mode: 'production',
    entry,
    resolve: { alias },
  });
}

export default defineConfig(configs);
