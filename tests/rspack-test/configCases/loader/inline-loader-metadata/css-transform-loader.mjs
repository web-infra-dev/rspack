export default function cssTransformLoader(source) {
  const { color } = this.getOptions();
  return `${source.replaceAll('TOKEN', color)}\n.extract-parallel-meta {\n  --parallel: ${Boolean(this.parallel)};\n}\n`;
}
