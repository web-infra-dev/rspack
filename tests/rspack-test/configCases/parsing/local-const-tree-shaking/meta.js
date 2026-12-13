const key = "url";
const { [key]: url } = import.meta;
export { url };
export const directUrl = import.meta.url;

export function readRuntimeKey() {
  const key = "main".slice(0);
  const { [key]: value, ["rspackRsc".slice(0)]: other } = import.meta;
  return [value, other];
}

const s64 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const s256 = s64 + s64 + s64 + s64;
const s1024 = s256 + s256 + s256 + s256;
const longKey = s256 + "x";
const oversized = s1024 + s1024 + s1024 + s1024 + "x";
const { url: longKeyUrl, [longKey]: other } = import.meta;
const { url: oversizedKeyUrl, [oversized]: extra } = import.meta;
export { longKeyUrl, oversizedKeyUrl };
