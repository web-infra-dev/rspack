
/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description: "should compile a file with multiple chunks",
  options(context) {
    return {
      entry: "./chunks",
      output: {
        environment: {
          logicalAssignment: true
        }
      }
    };
  },

  async check({ files, stats }) {
    expect(stats.chunks).toHaveLength(2);
    const asyncChunk = stats.chunks.find(chunk => !chunk.initial);
    expect(asyncChunk.files).toHaveLength(1);
    const chunkPath = `/${asyncChunk.files[0]}`;
    expect(Object.keys(files).sort()).toEqual(["/main.js", chunkPath].sort());
    const bundle = files["/main.js"];
    const chunk = files[chunkPath];
    expect(bundle).toMatch("function __webpack_require__(");
    expect(bundle).toMatch("__webpack_require__(/*! ./b */");
    expect(chunk).not.toMatch("__webpack_require__(/* ./b */");
    expect(bundle).toMatch("./chunks.js");
    expect(chunk).toMatch("./a.js");
    expect(chunk).toMatch("./b.js");
    expect(chunk).toMatch("This is a");
    expect(bundle).not.toMatch("This is a");
    expect(chunk).toMatch("This is b");
    expect(bundle).not.toMatch("This is b");
    expect(bundle).not.toMatch("4: function(");
    expect(bundle).not.toMatch("fixtures");
    expect(chunk).not.toMatch("fixtures");
    expect(bundle).toMatch("rspackChunk");
    expect(chunk).toMatch('(self["rspackChunk"] ||= []).push');
  }
};
