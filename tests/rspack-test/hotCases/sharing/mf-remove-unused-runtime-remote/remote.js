import { label } from './value.js';

it('should hot-update federation entry with federation runtime intact', async () => {
  expect(__webpack_require__.federation).toBeDefined();
  const initialRemote = await import('remote/mod');
  expect(`${label}:${initialRemote.default}`).toBe('remote-v1:remote-value');
  await NEXT_HMR();
  expect(__webpack_require__.federation).toBeDefined();
  const updatedRemote = await import('remote/mod');
  expect(`${label}:${updatedRemote.default}`).toBe('remote-v2:remote-value');
});

import.meta.webpackHot.accept('./value.js');
