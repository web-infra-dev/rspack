export type DescriptionReader = {
  (): string[];
  (key: string): unknown;
};

type DescriptionObject = Record<string, unknown>;
const unread = Symbol('unread description field');
const inspectCustom = Symbol.for('nodejs.util.inspect.custom');
const prototypeKey = Object.getOwnPropertyDescriptor(
  Object.prototype,
  '__proto__',
)?.set
  ? '__proto__'
  : undefined;

class DescriptionFileDataHandler implements ProxyHandler<DescriptionObject> {
  #read: DescriptionReader;
  #fields?: Map<string, unknown>;
  #keysLoaded = false;
  #prototypeLoaded = false;
  #hasInspector = true;
  readonly proxy: DescriptionObject;

  constructor(read: DescriptionReader) {
    this.#read = read;
    const target = {};
    // Node inspects the backing target directly, bypassing all Proxy traps.
    Object.defineProperty(target, inspectCustom, {
      configurable: true,
      value: () => this.#materialize(target),
    });
    // console.dir disables custom inspection but reads the target's tag before listing fields.
    Object.defineProperty(target, Symbol.toStringTag, {
      configurable: true,
      get: () => Reflect.get(this.#materialize(target), Symbol.toStringTag),
    });
    this.proxy = new Proxy(target, this);
  }

  // Property reads can precede enumeration. Insert the real keys in package order.
  #loadKeys(target: DescriptionObject) {
    if (this.#keysLoaded) return;
    for (const key of this.#read()) {
      if (key === prototypeKey) {
        this.#loadPrototype(target);
        continue;
      }
      Object.defineProperty(target, key, {
        value: this.#fields?.has(key) ? this.#fields.get(key) : unread,
        enumerable: true,
        configurable: true,
        writable: true,
      });
    }
    this.#fields = undefined;
    this.#keysLoaded = true;
    this.#prototypeLoaded = true;
  }

  // N-API sets properties on an ordinary object. A package's __proto__ can set its prototype.
  #loadPrototype(target: DescriptionObject) {
    if (this.#prototypeLoaded || prototypeKey === undefined) return;
    const prototype = this.#read(prototypeKey);
    if (prototype !== undefined) Reflect.set(target, prototypeKey, prototype);
    this.#prototypeLoaded = true;
  }

  #materialize(target: DescriptionObject) {
    this.#loadKeys(target);
    if (this.#hasInspector) {
      for (const name of Object.getOwnPropertyNames(target)) {
        if (Reflect.getOwnPropertyDescriptor(target, name)?.value === unread) {
          this.#loadValue(target, name);
        }
      }
      Reflect.deleteProperty(target, inspectCustom);
      Reflect.deleteProperty(target, Symbol.toStringTag);
      this.#hasInspector = false;
    }
    return target;
  }

  #prepareProperty(target: DescriptionObject, key: string | symbol) {
    if (key === inspectCustom || key === Symbol.toStringTag)
      this.#materialize(target);
    else this.#loadKeys(target);
  }

  #loadValue(target: DescriptionObject, key: string) {
    const value = this.#read(key);
    Object.defineProperty(target, key, { value });
    return value;
  }

  get(
    target: DescriptionObject,
    key: string | symbol,
    receiver: unknown,
  ): unknown {
    if (key === inspectCustom) this.#materialize(target);
    if (typeof key === 'string' && key !== prototypeKey && !this.#keysLoaded) {
      this.#fields ??= new Map();
      if (!this.#fields.has(key)) this.#fields.set(key, this.#read(key));
      const value = this.#fields.get(key);
      if (value !== undefined) return value;
    }
    this.#loadPrototype(target);
    if (key === Symbol.toStringTag && this.#hasInspector) {
      const prototype = Reflect.getPrototypeOf(target);
      return prototype === null
        ? undefined
        : Reflect.get(prototype, key, receiver);
    }
    const value = Reflect.get(target, key, receiver);
    return value === unread ? this.#loadValue(target, key as string) : value;
  }

  has(target: DescriptionObject, key: string | symbol) {
    if (key === Symbol.toStringTag && this.#hasInspector) {
      const prototype = this.getPrototypeOf(target);
      return prototype !== null && Reflect.has(prototype, key);
    }
    this.#prepareProperty(target, key);
    return Reflect.has(target, key);
  }

  ownKeys(target: DescriptionObject) {
    this.#loadKeys(target);
    const keys = Reflect.ownKeys(target);
    return this.#hasInspector
      ? keys.filter(
          (key) => key !== inspectCustom && key !== Symbol.toStringTag,
        )
      : keys;
  }

  getOwnPropertyDescriptor(target: DescriptionObject, key: string | symbol) {
    if (key === Symbol.toStringTag && this.#hasInspector) return undefined;
    this.#prepareProperty(target, key);
    const descriptor = Reflect.getOwnPropertyDescriptor(target, key);
    if (descriptor?.value === unread) {
      descriptor.value = this.#loadValue(target, key as string);
    }
    return descriptor;
  }

  set(
    target: DescriptionObject,
    key: string | symbol,
    value: unknown,
    receiver: unknown,
  ) {
    this.#prepareProperty(target, key);
    if (
      receiver === this.proxy &&
      Reflect.getOwnPropertyDescriptor(target, key)?.value === unread
    ) {
      return Reflect.defineProperty(target, key, { value });
    }
    return Reflect.set(target, key, value, receiver);
  }

  defineProperty(
    target: DescriptionObject,
    key: string | symbol,
    descriptor: PropertyDescriptor,
  ) {
    this.#prepareProperty(target, key);
    // A change to flags alone keeps the original value, even when freezing it.
    if (!(
      'value' in descriptor ||
      'get' in descriptor ||
      'set' in descriptor
    )) {
      this.getOwnPropertyDescriptor(target, key);
    }
    return Reflect.defineProperty(target, key, descriptor);
  }

  deleteProperty(target: DescriptionObject, key: string | symbol) {
    this.#prepareProperty(target, key);
    return Reflect.deleteProperty(target, key);
  }

  preventExtensions(target: DescriptionObject) {
    this.#materialize(target);
    return Reflect.preventExtensions(target);
  }

  getPrototypeOf(target: DescriptionObject) {
    this.#loadPrototype(target);
    return Reflect.getPrototypeOf(target);
  }

  setPrototypeOf(target: DescriptionObject, prototype: object | null) {
    this.#materialize(target);
    return Reflect.setPrototypeOf(target, prototype);
  }
}

export function createDescriptionFileData(
  read: DescriptionReader,
): DescriptionObject {
  return new DescriptionFileDataHandler(read).proxy;
}

export function wrapDescriptionFileData(value: unknown): unknown {
  return typeof value === 'function'
    ? createDescriptionFileData(value as DescriptionReader)
    : value;
}
