import { meta as entry, second } from './entry.js';
import { meta as other } from './second.js';

it('invalidates only the modules affected by a changed build or file dependency', async () => {
  const step = COMPILER_INDEX;
  const dirItems = ['a.txt:dir-a1'];
  if (step >= 4) dirItems.push(step === 4 ? 'b.txt:dir-b1' : 'b.txt:dir-b2');
  expect(second).toBe('second');
  expect(entry).toEqual({
    cfg:
      step < 2
        ? "export const cfg = 'cfg-v1';"
        : "export const cfg = 'cfg-v2';",
    dirItems,
    missingVal: step === 6 ? 'present' : 'absent',
    fileVal: step < 9 ? 'file-v1' : 'file-v2',
  });
  expect(other).toEqual({
    ...entry,
    secondOnlyVal: step < 8 ? 'second-v1' : 'second-v2',
  });
  if (step < 9) await NEXT_START();
});
