import state from './input.js';

it('restores context and missing dependencies and revalidates them on restart', async () => {
  const step = COMPILER_INDEX;
  const files = ['a.txt:ctx-a1'];
  if (step >= 2) files.push(step === 2 ? 'b.txt:ctx-b1' : 'b.txt:ctx-b2');
  expect(state.files).toEqual(files);
  expect(state.optional).toBe(
    step === 4 || step === 5 ? 'present-v1' : 'absent',
  );
  if (step < 6) await NEXT_START();
});
