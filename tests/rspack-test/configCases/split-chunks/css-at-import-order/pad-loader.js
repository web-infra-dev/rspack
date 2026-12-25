module.exports = function (source) {
  const { kind } = this.getOptions();
  if (kind === 'css') {
    if (!/(?:tailwind|library|theme)\.css$/.test(this.resourcePath)) {
      return source;
    }
    return `${source}\n${'.pad { color: #000; }\n'.repeat(1200)}`;
  }
  return `${source}\nexport const __pad = ${JSON.stringify('x'.repeat(25000))};\n`;
};
