import { defineConfig } from '@rspack/cli';
import createTestCases from '../_helpers/createTestCases.ts';

const conservativeExpectations: Record<string, string[] | boolean> = {
  './two-level': ['nested'],
  './named': ['namedObj'],
  './dynamic': true,
};

export default defineConfig(
  createTestCases({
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
    PureClass: {
      usedExports: ['PureClass'],
      expect: {
        './internal': ['BaseClass', 'staticProp'],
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
  }),
);
