function readMain(stats) {
  const { assetsByChunkName, chunks } = stats.toJson({
    assets: true,
    chunks: true,
  });
  return {
    id: chunks.find(({ names }) => names.includes('main')).id,
    files: assetsByChunkName.main,
  };
}

export default {
  validate(stats) {
    expect(stats.toJson({ errors: true }).errors).toEqual([]);
    const [before, after] = stats.stats.map(readMain);
    expect(before.id).not.toBe(after.id);
    expect(before.files).toHaveLength(2);
    expect(before.files).toEqual(after.files);
  },
};
