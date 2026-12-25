import { basename } from 'node:path';

export default function (source) {
  const file = basename(this.resourcePath);
  // The first name occurs after a newline. The last module reuses
  // names from earlier modules in reverse order.
  const names = {
    'mapped-a.js': ['alpha', 'shared'],
    'mapped-b.js': ['beta', 'gamma'],
    'mapped-c.js': ['gamma', 'shared'],
  };
  this.callback(null, source, {
    version: 3,
    sources: [file],
    sourcesContent: [source],
    names: names[file],
    mappings: 'AAAA;AACAA,iBAAiBC',
  });
}
