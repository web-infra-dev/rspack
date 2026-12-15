import { sharing } from '@rspack/core';

/** @type {import('@rspack/test-tools').TErrorCaseConfig[]} */
export default ['layer', 'issuerLayer'].map((field) => ({
  description: 'SharePlugin rejects an empty ' + field,
  options() {
    return {
      entry: './file',
      plugins: [
        new sharing.SharePlugin({
          enhanced: true,
          shared: { shared: { [field]: '' } },
        }),
      ],
    };
  },
  check({ errors }) {
    expect(errors).toHaveLength(1);
    expect(errors[0].message).toMatch(new RegExp(field + '.*non-empty'));
  },
}));
