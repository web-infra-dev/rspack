import { basename } from 'node:path';

export default function (source) {
  const file = basename(this.resourcePath);
  const maps = {
    // The first segment already has a name.
    'mapped-a.js': { names: ['alpha', 'shared'], mappings: 'AAAAA;AACAA,iBAAiBC' },
    // Skip two unnamed segments before the first name (index 16, VLQ "gB").
    'mapped-b.js': {
      names: [...Array.from({ length: 16 }, (_, i) => `unused${i}`), 'beta', 'gamma'],
      mappings: 'AAAA,CAAC;AACDgB,iBAAiBC',
    },
    // The local name order differs from the chunk name order.
    'mapped-c.js': { names: ['gamma', 'shared'], mappings: 'AAAA;AACAA,iBAAiBC' },
    // Same table, starting at index 1 and then moving backwards to index 0.
    'mapped-d.js': { names: ['gamma', 'shared'], mappings: 'AAAAC;AACAD,iBAAiBC' },
  };
  this.callback(null, source, {
    version: 3,
    sources: [file],
    sourcesContent: [source],
    ...maps[file],
  });
}
