export default async function (source) {
  const resolve = this.getResolve(
    this.query === '?custom' ? { modules: ['vendor'] } : undefined,
  );
  const file = await resolve(this.context, source.trim());
  return 'export default ' + JSON.stringify(this.utils.contextify(this.rootContext, file));
}
