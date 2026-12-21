import { label } from './value.js';

export async function loadRemote() {
  const mod = await import('remote/mod');
  return `${label}:${mod.default}`;
}

import.meta.webpackHot.accept('./value.js');
