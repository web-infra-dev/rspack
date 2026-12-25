// Names in a source map are not guaranteed to be unique. The mapping for the
// `foo()` call in mapped.js (line 2, column 36) uses the second `foo`, so its
// index changes when duplicate names are merged.
export default function (source) {
  this.callback(null, source, {
    version: 3,
    sources: ['original.js'],
    sourcesContent: ['import { foo } from "./foo.js";\nreturn foo();\n'],
    names: ['foo', 'foo', 'bar'],
    mappings: 'AAAA;oCACOC',
  });
}
