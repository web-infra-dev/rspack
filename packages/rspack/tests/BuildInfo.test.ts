import type * as binding from '@rspack/binding';
import { describe, expect, it } from 'rstack/test';
import {
  commitCustomFieldsToRust,
  pickCustomBuildInfoFields,
} from '../src/BuildInfo';
import { COMMIT_CUSTOM_FIELDS_SYMBOL } from '../src/util/symbols';

describe('commitCustomFieldsToRust', () => {
  it('commits an empty snapshot after deleting the sole custom field', () => {
    let rustExtras: Record<string, unknown> = {};
    const commits: Record<string, unknown>[] = [];
    const buildInfo: Record<PropertyKey, unknown> = {
      assets: {},
      onlyKey: 'worker-seeded',
      [COMMIT_CUSTOM_FIELDS_SYMBOL]() {
        rustExtras = pickCustomBuildInfoFields(buildInfo);
        commits.push(rustExtras);
      },
    };

    commitCustomFieldsToRust(buildInfo as unknown as binding.BuildInfo);
    expect(rustExtras).toEqual({ onlyKey: 'worker-seeded' });

    delete buildInfo.onlyKey;
    commitCustomFieldsToRust(buildInfo as unknown as binding.BuildInfo);
    expect(rustExtras).toEqual({});
    expect(commits).toEqual([{ onlyKey: 'worker-seeded' }, {}]);
  });
});
