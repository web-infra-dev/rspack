const MAP_JSON = JSON.stringify({
  version: 3,
  sources: ['style.css'],
  names: [],
  mappings: '',
});

export default function (source) {
  const withMap = source.trim() === 'with-map';
  const content = withMap ? '.a { color: red; }' : `.a { color: red; }${MAP_JSON}`;
  const sourceMap = withMap ? MAP_JSON : 'undefined';
  return `export default [[module.id, ${JSON.stringify(content)}, undefined, ${sourceMap}, undefined, "theme"]];`;
}
