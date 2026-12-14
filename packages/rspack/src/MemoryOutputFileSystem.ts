import path from 'node:path';
import type {
  JsMemoryAsset,
  JsMemoryFile,
  ThreadsafeNodeFS,
} from '@rspack/binding';
import type { IFs, Volume } from 'memfs';
import type { OutputFileSystem } from './util/fs';

type Inode = ReturnType<Volume['_core']['createNode']>;
type WriteAssets = NonNullable<ThreadsafeNodeFS['writeAssets']>;

const sources = new WeakMap<Inode, JsMemoryFile>();
interface MemoryOperations {
  writeAssets: WriteAssets;
  removeDirAll: (dir: string) => boolean;
}
const volumes = new WeakMap<OutputFileSystem, MemoryOperations>();

// Only the content of an emitted inode is lazy. Paths, links, descriptors,
// permissions, streams and watchers all belong to the same memfs volume.
const lazyMethods = {
  getSize(this: Inode) {
    return sources.get(this)!.size();
  },
  getBuffer(this: Inode) {
    this.atime = new Date();
    return sources.get(this)!.buffer();
  },
  read(
    this: Inode,
    data: ArrayBufferView,
    offset = 0,
    length = data.byteLength,
    position = 0,
  ) {
    this.atime = new Date();
    const target = Buffer.isBuffer(data)
      ? data
      : Buffer.from(data.buffer, data.byteOffset, data.byteLength);
    const result = sources.get(this)!.read(target, offset, length, position);
    return typeof result === 'number' ? result : result.copy(target, offset);
  },
  write(this: Inode, ...args: Parameters<Inode['write']>) {
    detach(this, true);
    return this.write(...args);
  },
  truncate(this: Inode, length = 0) {
    detach(this, length > 0);
    this.truncate(length);
  },
  setBuffer(this: Inode, data: Buffer) {
    detach(this, false);
    this.setBuffer(data);
  },
  setString(this: Inode, data: string) {
    detach(this, false);
    this.setString(data);
  },
};
const methods = Object.keys(lazyMethods);

// A partial write needs the old bytes. A full overwrite or truncate can drop
// the Rust source without ever rendering it.
function detach(node: Inode, preserve: boolean) {
  const previous = preserve ? node.getBuffer() : undefined;
  sources.get(node)!.release();
  sources.delete(node);
  for (const key of methods) Reflect.deleteProperty(node, key);
  if (previous) node.setBuffer(previous);
}

function writeAsset(
  volume: Volume,
  asset: JsMemoryAsset,
  dirs: Set<string>,
): boolean {
  const filename = path.resolve(asset.path);
  const core = volume._core;
  const dir = path.dirname(filename);
  if (!dirs.has(dir)) {
    volume.mkdirSync(dir, { recursive: true });
    dirs.add(dir);
  }
  const previous = core.getResolvedLink(filename)?.getNode();
  if (asset.compare && previous?.isFile()) {
    if (asset.immutable) return false;
    const old = sources.get(previous);
    if (
      old
        ? asset.file.equals(old)
        : previous.getSize() === asset.file.size() &&
          asset.file.buffer().equals(previous.getBuffer())
    ) {
      return false;
    }
  }

  const lastModified = previous?.mtime.getTime();
  // Opening without O_TRUNC avoids asking a lazy source map for its size.
  // ftruncate also notifies the volume's watchers of the modification.
  const fd = volume.openSync(filename, 'a');
  try {
    volume.ftruncateSync(fd, 0);
    const node = core.getFileByFd(fd).node;
    sources.set(node, asset.file);
    Object.assign(node, lazyMethods);
    if (lastModified !== undefined && node.mtime.getTime() <= lastModified) {
      node.mtime = new Date(lastModified + 1);
    }
  } finally {
    volume.closeSync(fd);
  }
  return true;
}

/** @internal */
export function getMemoryOperations(fs: OutputFileSystem) {
  return volumes.get(fs);
}

// Match the public Node overloads for the methods exposed by memfs, without
// making consumers of @rspack/core depend on memfs's internal types.
type NodeFs = typeof import('node:fs');
export type MemoryOutputFileSystem = Pick<NodeFs, keyof IFs & keyof NodeFs>;

/** A memfs volume with lazy, native-backed compilation outputs. */
export const MemoryOutputFileSystem = class {
  constructor() {
    const { createFsFromVolume, Volume } =
      require('memfs') as typeof import('memfs');
    const volume = new Volume();
    const fs = createFsFromVolume(volume);
    const output = Object.defineProperties(
      this,
      Object.getOwnPropertyDescriptors(fs),
    ) as this & MemoryOutputFileSystem;

    // Check on every emit so plugins installed after compiler creation can
    // intercept writes. Proxies and wrappers are not registered in this map.
    const { writeFile, mkdir, stat, readFile } = output;
    const { lstat, readdir, rmdir, unlink } = output;
    volumes.set(output, {
      // Recursive rm avoids lstat on every lazy file, which would otherwise
      // render each unread source map just before deleting it.
      removeDirAll(dir) {
        if (
          output.lstat !== lstat ||
          output.readdir !== readdir ||
          output.rmdir !== rmdir ||
          output.unlink !== unlink
        )
          return false;
        volume.rmSync(dir, { recursive: true, force: true });
        return true;
      },
      writeAssets(assets) {
        if (
          output.writeFile !== writeFile ||
          output.mkdir !== mkdir ||
          output.stat !== stat ||
          output.readFile !== readFile
        ) {
          for (const asset of assets) asset.file.release();
          return undefined;
        }
        const dirs = new Set<string>();
        return assets.map((asset) => {
          const written = writeAsset(volume, asset, dirs);
          if (!written) asset.file.release();
          return written;
        });
      },
    });
  }
} as new () => MemoryOutputFileSystem;
