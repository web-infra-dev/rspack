const MAP = {
  version: 3,
  sources: ['style.css'],
  names: [],
  mappings: '',
};
const MAP_JSON = JSON.stringify(MAP);

export default function (source) {
  const mode = source.trim();
  const content =
    mode === 'with-map' ? '.a { color: red; }' : `.a { color: red; }${MAP_JSON}`;
  const sourceMap = mode === 'with-map' ? JSON.stringify(MAP) : 'undefined';
  return `export default [[module.id, ${JSON.stringify(content)}, undefined, ${sourceMap}, undefined, "theme"]];`;
}
