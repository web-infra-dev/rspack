import { label } from './value.js';

it('should hot-update local entry without federation runtime', async () => {
  expect(__webpack_require__.federation).toBeUndefined();
  expect(label).toBe('local-v1');
  await NEXT_HMR();
  expect(__webpack_require__.federation).toBeUndefined();
  expect(label).toBe('local-v2');
});

import.meta.webpackHot.accept('./value.js');
