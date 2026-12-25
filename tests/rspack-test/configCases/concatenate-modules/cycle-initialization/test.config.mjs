export default {
  findBundle(_index, { entry, optimization, output }) {
    const names = new Set();
    if (optimization.splitChunks) names.add('common');
    for (const [name, options] of Object.entries(entry)) {
      if (options.runtime) names.add(options.runtime);
      names.add(name);
    }
    return [...names].map((name) => output.filename.replace('[name]', name));
  },
};
