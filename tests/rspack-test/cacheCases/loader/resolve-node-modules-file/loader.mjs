export default async function (source) {
  const file = await this.getResolve()(this.context, source.trim());
  return 'export default ' + JSON.stringify(this.utils.contextify(this.rootContext, file));
}
