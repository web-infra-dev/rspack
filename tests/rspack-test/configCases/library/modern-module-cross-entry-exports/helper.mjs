import * as api from './api.mjs';
import { value } from './state.mjs';

export function indirectRead() {
  return {
    keys: Object.keys(api),
    value,
  };
}
