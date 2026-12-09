import { helper } from './nested/helper.js';

const { dirname, filename: file } = import.meta;
export const entry = { dirname, file };
export { helper };
