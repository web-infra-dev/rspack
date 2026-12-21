export function read(get) {
  try {
    return get();
  } catch (error) {
    return error.name;
  }
}
