export default function (source) {
  this.emitFile(`${process.env.RSPACK_TEST_PARALLEL_LOADER_ENV}.txt`, '');
  return source;
}
