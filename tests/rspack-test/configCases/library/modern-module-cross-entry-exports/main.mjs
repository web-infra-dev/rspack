import * as api from './api.mjs';
import { value } from './state.mjs';

export function getApi() {
  return api;
}

export function read() {
  return value;
}
