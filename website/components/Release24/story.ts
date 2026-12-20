import type { Context } from './graphics';
import { loaderCache } from './loader';
import { diskOutput } from './output';

export function story(c: Context, p: number, portrait: boolean) {
  if (p < 6) diskOutput(c, p, portrait);
  else loaderCache(c, p, portrait);
}
