// Line 1 has two segments at column 0, of which the last one applies, and
// generated-only segments at columns 40 and 41, past the end of the line.
export default function (source) {
  this.callback(null, source, {
    version: 3,
    sources: ['original.js'],
    sourcesContent: ['/**/ mapped = 1;\nmapped += 1;\n'],
    names: [],
    mappings: 'AAAA,AAAK,wC,C;AACL',
  });
}
