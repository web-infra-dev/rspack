import path from 'node:path';
import { defineConfig } from '../../../dist/index.js';

export default defineConfig({
  context: path.resolve(import.meta.dirname, 'fixtures'),
  mode: 'production',
});
