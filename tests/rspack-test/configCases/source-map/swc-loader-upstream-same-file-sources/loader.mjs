import path from 'node:path';

/** @type {import("@rspack/core").LoaderDefinition} */
export default function (content) {
  const name = path.basename(this.resourcePath, '.vue');
  // Like vue-loader@15, only the script block has a source map.
  if (this.resourceQuery === '?template') {
    return `export default '${name} template';`;
  }
  // Its source is relative to the project, but `<script setup>` only has the file name.
  const sourceRoot = content.includes('<script setup>')
    ? undefined
    : path
        .dirname(path.relative(this.rootContext, this.resourcePath))
        .replaceAll('\\', '/');
  this.callback(null, `export default '${name} script';`, {
    version: 3,
    sourceRoot,
    sources: [`${name}.vue`],
    sourcesContent: [content],
    names: [],
    mappings: 'AAKA',
  });
}
