import path from 'node:path';

/** @type {import("@rspack/core").LoaderDefinition} */
export default function (content) {
  this.callback(null, content, {
    version: 3,
    sourceRoot: 'components',
    sources: [path.basename(this.resourcePath)],
    sourcesContent: [content],
    names: [],
    mappings: 'AAAA',
  });
}
