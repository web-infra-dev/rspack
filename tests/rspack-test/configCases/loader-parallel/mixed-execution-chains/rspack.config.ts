import path from 'node:path';
import { defineConfig } from '@rspack/cli';

export default defineConfig({
  context: import.meta.dirname,
  module: {
    rules: [
      {
        test: /mixed-[12]\.js$/,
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
            parallel: false,
            options: { name: 'main-3' },
          },
          {
            loader: './stage-loader.mjs',
            parallel: true,
            options: { name: 'parallel-4' },
          },
          {
            loader: './stage-loader.mjs',
            parallel: false,
            options: { name: 'main-5' },
          },
        ],
      },
      {
        test: /pitch-shortcircuit\.js$/,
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
            options: { name: 'main-unreached-3' },
          },
        ],
      },
      {
        test: path.join(import.meta.dirname, 'passthrough-additional-data.js'),
        use: [
          {
            loader: './parallel-consumer.mjs',
            parallel: true,
            options: {},
          },
          'builtin:test-passthrough-loader',
          {
            loader: './main-producer.mjs',
            parallel: false,
            options: {},
          },
        ],
      },
      {
        test: path.join(import.meta.dirname, 'pitch-additional-data.js'),
        use: [
          {
            loader: './parallel-consumer.mjs',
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
    ],
  },
});
