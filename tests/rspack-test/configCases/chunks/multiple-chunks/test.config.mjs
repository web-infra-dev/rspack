import fs from 'node:fs';
import path from 'node:path';

export default {
  validate({ stats: [stats] }) {
    const { compilation } = stats;
    const { chunks } = stats.toJson({ all: false, chunks: true });
    expect(chunks).toHaveLength(2);
    const asyncChunk = chunks.find((chunk) => !chunk.initial);
    expect(asyncChunk.files).toHaveLength(1);
    const [filename] = asyncChunk.files;
    expect(
      compilation
        .getAssets()
        .map((asset) => asset.name)
        .sort(),
    ).toEqual(['main.js', filename].sort());
    const output = compilation.outputOptions.path;
    const bundle = fs.readFileSync(path.join(output, 'main.js'), 'utf8');
    const chunk = fs.readFileSync(path.join(output, filename), 'utf8');
    const rspackRuntime =
      compilation.options.experiments.runtimeMode === 'rspack';
    const requireName = rspackRuntime
      ? '__rspack_require'
      : '__webpack_require__';
    const call = rspackRuntime ? '__rspack_context.r' : requireName;
    expect(bundle).toContain('function ' + requireName + '(');
    expect(bundle).toContain(call + '(/*! ./b */');
    expect(chunk).not.toContain(call + '(/* ./b */');
    expect(chunk).not.toContain(call + '(/*! ./b */');
    expect(bundle).toContain('./chunks.js');
    expect(chunk).toContain('./a.js');
    expect(chunk).toContain('./b.js');
    expect(chunk).toContain('This is a');
    expect(bundle).not.toContain('This is a');
    expect(chunk).toContain('This is b');
    expect(bundle).not.toContain('This is b');
    expect(bundle).not.toContain('4: function(');
    const context = path.basename(compilation.options.context);
    expect(bundle).not.toContain(context);
    expect(chunk).not.toContain(context);
    expect(bundle).toContain('rspackChunk');
    expect(chunk).toContain('(self["rspackChunk"] ||= []).push');
  },
};
