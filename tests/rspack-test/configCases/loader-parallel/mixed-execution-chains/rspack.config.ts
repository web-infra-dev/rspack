import { defineConfig } from '@rspack/cli';

export default defineConfig({
  context: import.meta.dirname,
  module: {
    rules: [
      {
        test: /fixture\.js$/,
        oneOf: [
          {
            resourceQuery: /^\?mixed-[12]$/,
            use: [
              {
                loader: './stage-loader.mjs',
                options: { name: 'main-0', emitResult: true },
              },
              {
                loader: './nopitch-loader.mjs',
                parallel: true,
                options: { name: 'parallel-nopitch-1' },
              },
              {
                loader: './nopitch-loader.mjs',
                parallel: true,
                options: { name: 'parallel-nopitch-2' },
              },
              {
                loader: './stage-loader.mjs',
                parallel: true,
                options: { name: 'parallel-3' },
              },
              {
                loader: './stage-loader.mjs',
                parallel: false,
                options: { name: 'main-4' },
              },
            ],
          },
          {
            resourceQuery: /^\?pitch-shortcircuit$/,
            use: [
              {
                loader: './stage-loader.mjs',
                options: { name: 'main-0', emitResult: true },
              },
              {
                loader: './nopitch-loader.mjs',
                parallel: true,
                options: { name: 'parallel-nopitch-1' },
              },
              {
                loader: './stage-loader.mjs',
                parallel: true,
                options: {
                  name: 'parallel-2',
                  pitchReturn: true,
                },
              },
              {
                loader: './stage-loader.mjs',
                parallel: true,
                options: { name: 'parallel-unreached-3' },
              },
              {
                loader: './stage-loader.mjs',
                options: { name: 'main-unreached-4' },
              },
            ],
          },
          {
            resourceQuery: /^\?passthrough$/,
            use: [
              {
                loader: './additional-data-consumer.mjs',
                parallel: true,
                options: {},
              },
              'builtin:test-passthrough-loader',
              {
                loader: './additional-data-producer.mjs',
                parallel: false,
                options: {
                  suffix: 'from-main',
                  data: { fromMain: 'ok', count: 42 },
                },
              },
            ],
          },
          {
            resourceQuery: /^\?pitch-additional$/,
            use: [
              {
                loader: './additional-data-consumer.mjs',
                parallel: true,
                options: {},
              },
              {
                loader: './main-pitch-producer.mjs',
                options: {},
              },
              {
                loader: './stage-loader.mjs',
                parallel: true,
                options: { name: 'parallel-unreached' },
              },
            ],
          },
          {
            resourceQuery: /^\?parallel-to-main$/,
            use: [
              {
                loader: './additional-data-consumer.mjs',
                options: {},
              },
              'builtin:test-passthrough-loader',
              {
                loader: './additional-data-producer.mjs',
                parallel: true,
                options: {
                  suffix: 'from-parallel',
                  data: { fromParallel: 'ok', nested: [1, 2, 3] },
                },
              },
            ],
          },
        ],
      },
    ],
  },
});
