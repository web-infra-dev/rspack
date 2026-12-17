import { readCustom } from './meta-dep.js';

const __rspack_import_meta__ = 7;
import.meta.custom = { value: 42 };
const { url, custom } = import.meta;
globalThis.result = {
  value: custom?.value,
  same: custom === import.meta[globalThis.key],
  other: readCustom(null),
  url,
  mode: import.meta.env.MODE,
  local: __rspack_import_meta__,
};
