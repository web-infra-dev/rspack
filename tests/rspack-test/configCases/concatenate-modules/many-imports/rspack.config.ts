import { defineConfig } from '@rspack/cli';
import { experiments } from '@rspack/core';

const modules: Record<string, string> = {};
const imports: string[] = [];
const names: string[] = [];
for (let i = 0; i < 80; i++) {
  modules[`leaf-${i}.js`] = `export default ${i};`;
  imports.push(`import value${i} from './leaf-${i}.js';`);
  names.push(`value${i}`);
}
modules['values.js'] = `
  ${imports.join('\n')}
  export const values = [${names.join(',')}, ${names.reverse().join(',')}];
`;

export default defineConfig({
  mode: 'production',
  module: {
    // Each inactive side-effect connection precedes an active specifier.
    rules: [{ test: /leaf-\d+\.js$/, sideEffects: false }],
  },
  optimization: {
    concatenateModules: true,
    inlineExports: false,
    minimize: false,
  },
  plugins: [new experiments.VirtualModulesPlugin(modules)],
  stats: { modules: true, nestedModules: true },
});
