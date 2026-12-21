import { sharing } from '@rspack/core';
import { expect, it } from 'rstack/test';

it('rejects an empty layer on a provided module', () => {
  expect(
    () =>
      new sharing.ProvideSharedPlugin({
        enhanced: true,
        provides: { shared: { shareKey: 'shared', layer: '' } },
      }),
  ).toThrow(/layer.*non-empty/);
});

it.each(['layer', 'issuerLayer'])(
  'rejects an empty %s on a consumed module',
  (field) => {
    expect(
      () =>
        new sharing.ConsumeSharedPlugin({
          enhanced: true,
          consumes: { shared: { [field]: '' } },
        }),
    ).toThrow(new RegExp(field + '.*non-empty'));
  },
);
