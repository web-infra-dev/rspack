import { basename } from 'node:path';

export default function (source) {
  const file = basename(this.resourcePath);
  // The last module reuses the first two sources in reverse order.
  const sources = file === 'mapped-c.js' ? ['mapped-b.js', 'mapped-a.js'] : [file];
  this.callback(null, source, {
    version: 3,
    sources,
    names: ['first', 'second'],
    mappings: sources.length === 1 ? 'AAAAA;AACAA,iBAAiBC' : 'AAAAA;ACCAA,iBAAiBC',
  });
}
