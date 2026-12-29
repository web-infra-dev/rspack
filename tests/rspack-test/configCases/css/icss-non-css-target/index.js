import * as composed from './composes.module.css';
import * as imported from './import.module.css';
import * as valued from './value.module.css';

it('should report errors and skip runtime evaluation for non-CSS ICSS targets', () => {
  expect({
    composed,
    imported,
    valued,
    jsEvaluated: globalThis.__cssNonCssTargetEvaluated,
  }).toMatchFileSnapshotSync(`${__SNAPSHOT__}/exports.txt`);
});
