import * as direct from './direct-style-exports-only.module.css';
import * as exportsOnly from './exports-only.module.css';

it('should not inject styles when exportsOnly is true', () => {
  expect({
    direct,
    exportsOnly,
    styleCount: document.getElementsByTagName('style').length,
  }).toMatchFileSnapshotSync(`${__SNAPSHOT__}/exports.txt`);
});
