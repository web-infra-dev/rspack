import type { TConfigCaseConfig } from '@rspack/test-tools';

const config: TConfigCaseConfig = {
  findBundle(i) {
    if (i === 0) return './default/main.js';
    if (i === 1) return './relative/main.js';
    return './static/main.mjs';
  },
};

export default config;
