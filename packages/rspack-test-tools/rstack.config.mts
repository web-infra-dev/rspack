import { define } from 'rstack';

const commonConfig = {
  syntax: ['es2023'],
  bundle: false,
};

define.lib({
  lib: [
    {
      ...commonConfig,
      format: 'cjs',
    },
    {
      ...commonConfig,
      format: 'esm',
      shims: {
        esm: {
          require: true,
        },
      },
      redirect: {
        dts: {
          extension: true,
        },
      },
      dts: true,
    },
  ],
  source: {
    tsconfigPath: './tsconfig.build.json',
  },
});
