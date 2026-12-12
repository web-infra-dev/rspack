const CHAR_LOWERCASE_A = 97;
const CHAR_LOWERCASE_Z = 122;
const CHAR_F = 70;
const CHAR_LOWER_F = 102;

const FILE_URL_REGEXP = /^file:\//i;
const FORWARD_SLASH_REGEXP = /\//g;

const isWindows =
  typeof process !== 'undefined' && process.platform === 'win32';

export function isFileURL(maybePath: string): boolean {
  const c0 = maybePath.charCodeAt(0);
  return (
    (c0 === CHAR_LOWER_F || c0 === CHAR_F) && FILE_URL_REGEXP.test(maybePath)
  );
}

function getPathFromURLWin32(url: URL): string {
  const { hostname } = url;
  let { pathname } = url;
  for (let n = 0; n < pathname.length; n++) {
    if (pathname[n] === '%') {
      const third = (pathname.codePointAt(n + 2) || 0) | 0x20;
      if (
        (pathname[n + 1] === '2' && third === 102) || // 2f / 2F (/)
        (pathname[n + 1] === '5' && third === 99) // 5c / 5C (\)
      ) {
        throw new TypeError(
          'File URL path must not include encoded \\ or / characters',
        );
      }
    }
  }
  pathname = pathname.replace(FORWARD_SLASH_REGEXP, '\\');
  pathname = decodeURIComponent(pathname);
  if (hostname !== '') {
    return `\\\\${hostname}${pathname}`;
  }
  const letter = (pathname.codePointAt(1) || 0) | 0x20;
  const sep = pathname.charAt(2);
  if (letter < CHAR_LOWERCASE_A || letter > CHAR_LOWERCASE_Z || sep !== ':') {
    throw new TypeError('File URL path must be absolute');
  }
  return pathname.slice(1);
}

function getPathFromURLPosix(url: URL): string {
  if (url.hostname !== '') {
    throw new TypeError('File URL host must be "localhost" or empty');
  }
  const { pathname } = url;
  for (let n = 0; n < pathname.length; n++) {
    if (pathname[n] === '%') {
      const third = (pathname.codePointAt(n + 2) || 0) | 0x20;
      if (pathname[n + 1] === '2' && third === 102) {
        throw new TypeError(
          'File URL path must not include encoded / characters',
        );
      }
    }
  }
  return decodeURIComponent(pathname);
}

export function fileURLToPath(
  input: string | URL,
  options?: { windows?: boolean },
): string {
  const url = typeof input === 'string' ? new URL(input) : input;
  if (url.protocol !== 'file:') {
    throw new TypeError('The URL must be of scheme file');
  }
  const windows =
    options && options.windows !== undefined ? options.windows : isWindows;
  return windows ? getPathFromURLWin32(url) : getPathFromURLPosix(url);
}

export function toPath(maybeURL: string | URL): string {
  if (maybeURL instanceof URL) return fileURLToPath(maybeURL);
  return isFileURL(maybeURL) ? fileURLToPath(maybeURL) : maybeURL;
}
