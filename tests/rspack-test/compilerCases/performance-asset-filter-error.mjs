import { createFsFromVolume, Volume } from "memfs";

export default {
  description: "should pass performance.assetFilter errors to the run callback",
  options() {
    return {
      performance: {
        hints: "warning",
        assetFilter() {
          throw new Error("asset filter failed");
        },
      },
    };
  },
  async compiler(context, compiler) {
    compiler.outputFileSystem = createFsFromVolume(new Volume());
  },
  async build(context, compiler) {
    const error = await new Promise((resolve) => {
      compiler.run((err) => resolve(err));
    });
    expect(error).toBeInstanceOf(Error);
    expect(error.message).toContain("asset filter failed");
  },
};
