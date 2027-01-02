import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: { parser: { javascript: { reexportExportsPresence: 'warn' } } },
  optimization: { concatenateModules: false },
});
