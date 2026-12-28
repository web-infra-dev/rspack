import { read } from './value';

it('only emits the concatenated bundle when its own input changes', () => {
  expect(read()).toBe(WATCH_STEP === '2' ? 2 : 0);
  const emitted = __STATS__.assets.some(
    asset => asset.name === 'bundle.js' && asset.emitted,
  );
  expect(emitted).toBe(WATCH_STEP !== '1');
});
