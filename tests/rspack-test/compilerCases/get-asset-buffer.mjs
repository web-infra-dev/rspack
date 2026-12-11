/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description: "should read asset bytes into an independent Buffer",
  compiler(_context, compiler) {
    compiler.hooks.thisCompilation.tap("GetAssetBufferTest", compilation => {
      const bytes = Buffer.from([0x00, 0xff]);
      compilation.emitAsset("binary.bin", new compiler.rspack.sources.RawSource(bytes));

      const buffer = compilation.getAssetBuffer("binary.bin");
      expect(Buffer.isBuffer(buffer)).toBe(true);
      expect(buffer).toEqual(bytes);

      buffer.fill(1);
      expect(compilation.getAssetBuffer("binary.bin")).toEqual(bytes);
      expect(compilation.getAssetBuffer("missing.bin")).toBeUndefined();
    });
  },
};
