/*!
 * Adapted from @napi-rs/wasm-runtime 1.2.7 (wasm-runtime/fs-proxy.js).
 * Copyright (c) 2020-present LongYinan
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */

// Remove when the bundled NAPI-RS runtime includes the fix for
// https://github.com/napi-rs/napi-rs/issues/3782.

// Header words carry the status, value type, and unsigned payload byte length.
const RESPONSE_HEADER_SIZE = 16
const RESPONSE_PAYLOAD_SIZE = 10240
const STATUS_OK = 0
const STATUS_ERROR = 1
const STATUS_RESIZE = 2
const STATUS_WAITING = 21

/**
 * @param {unknown} value
 */
const getType = (value) => {
  if (value === undefined) return 0
  if (value === null) return 1
  if (isBuffer(value)) return 10
  const t = typeof value
  if (t === 'boolean') return 2
  if (t === 'number') return 3
  if (t === 'string') return 4
  if (t === 'object') return 6
  if (t === 'bigint') return 9
  return -1
}

/**
 * @param {unknown} value
 * @returns {value is Uint8Array}
 */
const isBuffer = (value) => {
  const BufferCtor = globalThis.Buffer
  if (typeof BufferCtor?.isBuffer === 'function') {
    return BufferCtor.isBuffer(value)
  }
  return value instanceof Uint8Array && value.constructor?.name === 'Buffer'
}

/**
 * @param {import('memfs').IFs} memfs
 * @param {any} value
 * @param {ReturnType<typeof getType>} type
 * @returns {Uint8Array}
 */
const encodeValue = (memfs, value, type) => {
  switch (type) {
    case 0:
    case 1:
      return new Uint8Array(0)
    case 2: {
      const view = new Int32Array(1)
      view[0] = value ? 1 : 0
      return new Uint8Array(view.buffer)
    }
    case 3: {
      const view = new Float64Array(1)
      view[0] = value
      return new Uint8Array(view.buffer)
    }
    case 4: {
      const view = new TextEncoder().encode(value)
      return view
    }
    case 10:
      return new Uint8Array(value)
    case 6: {
      function storeConstructor(obj, memfs, processed = new WeakSet()) {
        if (!obj || typeof obj !== 'object') {
          return
        }

        if (processed.has(obj)) {
          return
        }

        processed.add(obj)

        const [entry] =
          Object.entries(memfs).filter(
            ([_key, v]) => v === obj.constructor,
          )[0] ?? []
        if (entry) {
          Object.defineProperty(obj, '__constructor__', {
            configurable: true,
            writable: true,
            enumerable: true,
            value: entry,
          })
        }

        for (const value of Object.values(obj)) {
          storeConstructor(value, memfs, processed)
        }
      }

      storeConstructor(value, memfs)

      const json = JSON.stringify(value, (_, value) => {
        if (typeof value === 'bigint') {
          return `BigInt(${String(value)})`
        }
        if (value instanceof Error) {
          return {
            ...value,
            message: value.message,
            stack: value.stack,
            __error__: value.constructor.name,
          }
        }
        return value
      })
      const view = new TextEncoder().encode(json)
      return view
    }
    case 9: {
      return new TextEncoder().encode(String(value))
    }
    case -1:
    default:
      throw new Error('unsupported data')
  }
}

/**
 * @param {typeof import('memfs')} memfs
 * @param {Uint8Array} payload
 * @param {number} type
 * @returns {any}
 */
const decodeValue = (memfs, payload, type) => {
  if (type === 0) return undefined
  if (type === 1) return null
  if (type === 2)
    return Boolean(new Int32Array(payload.buffer, payload.byteOffset, 1)[0])
  if (type === 3)
    return new Float64Array(payload.buffer, payload.byteOffset, 1)[0]
  if (type === 4) return new TextDecoder().decode(payload.slice())
  if (type === 10) {
    const BufferCtor = globalThis.Buffer
    if (typeof BufferCtor?.from === 'function') {
      return BufferCtor.from(payload)
    }
    return payload.slice()
  }
  if (type === 6) {
    const obj = JSON.parse(
      new TextDecoder().decode(payload.slice()),
      (_key, value) => {
        if (typeof value === 'string') {
          const matched = value.match(/^BigInt\((-?\d+)\)$/)
          if (matched && matched[1]) {
            return BigInt(matched[1])
          }
        }
        return value
      },
    )

    function loadConstructor(obj, memfs, processed = new WeakSet()) {
      if (!obj || typeof obj !== 'object') {
        return
      }

      if (processed.has(obj)) {
        return
      }

      processed.add(obj)

      if (obj.__constructor__) {
        const ctor = obj.__constructor__
        delete obj.__constructor__
        Object.setPrototypeOf(obj, memfs[ctor].prototype)
      }

      for (const value of Object.values(obj)) {
        loadConstructor(value, memfs, processed)
      }
    }

    loadConstructor(obj, memfs)

    if (obj.__error__) {
      const name = obj.__error__
      const ErrorConstructor = globalThis[name] || Error
      delete obj.__error__
      const err = new ErrorConstructor(obj.message)
      Object.defineProperty(err, 'stack', {
        configurable: true,
        enumerable: false,
        writable: true,
        value: err.stack,
      })
      Object.defineProperty(err, Symbol.toStringTag, {
        configurable: true,
        enumerable: false,
        writable: true,
        value: name,
      })
      for (const [k, v] of Object.entries(obj)) {
        if (k === 'message' || k === 'stack') continue
        err[k] = v
      }
      return err
    }
    return obj
  }
  if (type === 9) {
    return BigInt(new TextDecoder().decode(payload.slice()))
  }
  throw new Error('unsupported data')
}

function encodeError(fs, error) {
  try {
    const type = getType(error)
    return { status: STATUS_ERROR, type, payload: encodeValue(fs, error, type) }
  } catch {
    let message
    try {
      message = String(error)
    } catch {
      message = 'Unserializable thrown value'
    }
    return { status: STATUS_ERROR, type: 4, payload: new TextEncoder().encode(message) }
  }
}

function callFs(fs, method, args) {
  try {
    const value = fs[method].apply(fs, args)
    const type = getType(value)
    return { status: STATUS_OK, type, payload: encodeValue(fs, value, type) }
  } catch (error) {
    return encodeError(fs, error)
  }
}

function signalResponse(sab, status, type, length) {
  Atomics.store(sab, 1, type)
  Atomics.store(sab, 2, length)
  Atomics.store(sab, 0, status)
  Atomics.notify(sab, 0)
}

function writeResponse(sab, { status, type, payload }) {
  new Uint8Array(sab.buffer, RESPONSE_HEADER_SIZE).set(payload)
  signalResponse(sab, status, type, payload.length)
}

export function attachFsProxy(worker, fs) {
  // A worker makes synchronous calls, so only one encoded response can be pending.
  let pendingResponse
  const clearPendingResponse = () => {
    pendingResponse = undefined
  }
  const onMessage = ({ data }) => {
    if (data?.type === 'error') clearPendingResponse()
    const request = data?.__fs__
    if (!request) return

    const { sab } = request
    if (request.cancel) {
      clearPendingResponse()
      return
    }

    const capacity = sab.byteLength - RESPONSE_HEADER_SIZE
    if (request.resume) {
      const response = pendingResponse
      clearPendingResponse()
      if (response && response.payload.length <= capacity) {
        writeResponse(sab, response)
      } else {
        // Continuations always supply a buffer larger than the initial one.
        writeResponse(sab, encodeError(fs, new Error('Invalid file system response buffer')))
      }
      return
    }

    clearPendingResponse()
    const response = callFs(fs, request.type, request.payload)
    const length = response.payload.length
    if (length <= capacity) {
      writeResponse(sab, response)
    } else if (request.allowResize && length <= 0xffffffff) {
      pendingResponse = response
      signalResponse(sab, STATUS_RESIZE, 0, length)
    } else {
      writeResponse(sab, encodeError(fs, new RangeError('payload overflow')))
    }
  }

  worker.addEventListener('message', onMessage)
  worker.addEventListener('error', clearPendingResponse)

  // emnapi can terminate pool workers directly.
  const terminate = worker.terminate
  worker.terminate = function () {
    const result = terminate.call(this)
    worker.removeEventListener('message', onMessage)
    worker.removeEventListener('error', clearPendingResponse)
    clearPendingResponse()
    return result
  }
}

function allocateResponseBuffer(payloadSize) {
  // Int32Array requires a multiple of four bytes.
  const byteLength = Math.ceil((RESPONSE_HEADER_SIZE + payloadSize) / 4) * 4
  return new Int32Array(new SharedArrayBuffer(byteLength))
}

function requestResponse(request) {
  const { sab } = request
  Atomics.store(sab, 0, STATUS_WAITING)
  postMessage({ __fs__: request })
  Atomics.wait(sab, 0, STATUS_WAITING)
  return Atomics.load(sab, 0)
}

export function createFsProxy(memfs) {
  return new Proxy({}, {
    get(_target, method) {
      return (...args) => {
        let sab = allocateResponseBuffer(RESPONSE_PAYLOAD_SIZE)
        let status = requestResponse({ sab, type: method, payload: args, allowResize: true })
        if (status === STATUS_RESIZE) {
          try {
            sab = allocateResponseBuffer(Atomics.load(sab, 2) >>> 0)
            status = requestResponse({ sab, resume: true })
          } catch (error) {
            postMessage({ __fs__: { cancel: true } })
            throw error
          }
        }

        const type = Atomics.load(sab, 1)
        const size = Atomics.load(sab, 2) >>> 0
        const payload = new Uint8Array(sab.buffer, RESPONSE_HEADER_SIZE, size)
        const value = decodeValue(memfs, payload, type)
        if (status === STATUS_ERROR) throw value
        return value
      }
    },
  })
}
