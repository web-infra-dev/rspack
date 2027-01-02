import path from 'node:path';

const filtered = [];

export default {
  description: 'should check each file once in performance hints',
  options() {
    return {
      context: path.join(import.meta.dirname, 'performance-size-limits'),
      entry: ['./a.css', './b.css'],
      output: { cssFilename: 'shared.css' },
      optimization: {
        splitChunks: {
          cacheGroups: {
            b: { test: /b\.css$/, name: 'b', chunks: 'all', enforce: true },
          },
        },
      },
      performance: {
        hints: 'warning',
        maxEntrypointSize: 1.234,
        assetFilter(name) {
          filtered.push(name);
          return true;
        },
      },
    };
  },
  check({ errors, warnings }) {
    expect(errors).toHaveLength(0);
    expect(filtered).toEqual(['shared.css']);
    const { message } = warnings[0];
    expect(message).toContain('recommended limit (1.23 bytes)');
    expect(message.match(/shared\.css/g)).toHaveLength(1);
  },
};
