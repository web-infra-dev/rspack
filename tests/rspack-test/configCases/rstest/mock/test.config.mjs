// Give Config and RuntimeModeConfig separate copies so they can create
// node_modules/linked-manual-mock concurrently.
export default {
  isolateSource: true,
  findBundle(i, options) {
    if (options.output?.filename === '[name].js') {
      return Object.keys(options.entry).map((name) => `./${name}.js`);
    }
    return `./bundle${i}.js`;
  },
};
