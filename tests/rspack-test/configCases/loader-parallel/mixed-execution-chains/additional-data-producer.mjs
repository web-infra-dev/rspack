export default function (content) {
  const { suffix, data } = this.getOptions();
  this.callback(null, `${content.trim()}:${suffix}`, null, data);
}
