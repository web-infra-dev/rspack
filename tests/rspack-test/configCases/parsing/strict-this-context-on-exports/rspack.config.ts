import { defineConfig } from '@rspack/cli';

export default [false, true].map((concatenateModules, index) =>
  defineConfig({
    mode: 'production',
    node: {
      __dirname: false,
      __filename: false,
    },
    output: {
      filename: `bundle${index}.js`,
    },
    module: {
      rules: [
        {
          test: /(exporter-loose|exporter-strict|star-loose|barrel-loose|default-of-import|cjs-loose)\.js$/,
          parser: {
            strictThisContextOnExports: false,
          },
        },
        {
          test: /exporter-strict\.js$/,
          parser: {
            strictThisContextOnExports: true,
          },
        },
      ],
    },
    optimization: {
      concatenateModules,
      sideEffects: false,
      minimize: false,
      mangleExports: false,
      inlineExports: false,
    },
  }),
);
