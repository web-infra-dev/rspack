export default {
  description: 'should report performance.assetFilter errors with their stack',
  options() {
    return {
      entry: './entry-point.js',
      performance: {
        hints: 'warning',
        assetFilter() {
          throw new Error('asset filter failed');
        },
      },
    };
  },
  check({ errors }) {
    expect(errors).toHaveLength(1);
    expect(errors[0]).toBeInstanceOf(Error);
    expect(errors[0].message).toContain('asset filter failed');
    expect(errors[0].stack).toMatch(
      /at (?:\w+\.)*assetFilter \(.*[/\\]errorCases[/\\]performance-asset-filter-error\.mjs:\d+:\d+\)/,
    );
  },
};
