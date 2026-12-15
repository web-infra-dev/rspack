import a from './a.js';
import k from './k.js';

it('keeps the module graph usable after finishMake', () => {
  expect(__STATS__.children).toHaveLength(3);
  const removed = OPERATION === 'orphan' && WATCH_STEP === '1';
  expect([a, k]).toEqual([removed ? 'removed' : 'h', 'k']);
});
