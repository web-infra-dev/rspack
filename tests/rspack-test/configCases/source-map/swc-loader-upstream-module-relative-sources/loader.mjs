import path from 'node:path';

/** @type {import("@rspack/core").LoaderDefinition} */
export default function (content) {
  const { sourceRoot } = this.getOptions();
  this.callback(null, content, {
    version: 3,
    sourceRoot,
    sources: [`${path.basename(this.resourcePath, '.js')}.ts`],
    sourcesContent: [content],
    names: [],
    mappings: 'AAAA',
  });
}
