export default {
  findBundle(index, options) {
    return ['a', 'b'].map((name) =>
      options.output.filename.replace('[name]', name),
    );
  },
};
