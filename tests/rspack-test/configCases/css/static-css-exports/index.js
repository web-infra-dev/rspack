import * as cycle from './cycle.module.css';
import { active } from './style-entry.module.css';
import * as textReexport from './text-reexport.module.css';

it('should keep CSS exports purely static while preserving @import and used composes side effects', () => {
  expect({
    active,
    cycle,
    textReexport,
    styles: Array.from(document.getElementsByTagName('style')).map(
      (style) => style.textContent,
    ),
  }).toMatchFileSnapshotSync(`${__SNAPSHOT__}/exports.txt`);
});
