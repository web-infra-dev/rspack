import fs from 'node:fs';
import './helper.mjs';
import './cycle-a.mjs';

export default function () {
  fs.appendFileSync(new URL('./runs.txt', import.meta.url), 'x');
  // Read the current files even when Node has cached the imported modules.
  const helper = fs.readFileSync(
    new URL('./helper.mjs', import.meta.url),
    'utf8',
  );
  const cycle = fs.readFileSync(
    new URL('./cycle-b.mjs', import.meta.url),
    'utf8',
  );
  return 'export default ' + JSON.stringify({ helper, cycle });
}
