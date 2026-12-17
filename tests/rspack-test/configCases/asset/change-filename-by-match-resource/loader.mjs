export default function (source) {
  // Mutating module.matchResource is not preserved in module build cache.
  this.cacheable(false);
  this._module.matchResource = "renamed-img.jpg";
  return source;
}
