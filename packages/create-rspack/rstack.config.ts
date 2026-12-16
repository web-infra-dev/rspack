import { define } from 'rstack';
import { createMinifyConfig } from '../../scripts/config/lib.ts';

define.lib({
  lib: [{ format: 'esm', syntax: ['es2023'] }],
  output: {
    minify: createMinifyConfig(),
  },
});
