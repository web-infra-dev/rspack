#[repr(C)]
pub struct Header {
  version: u32,
  size: usize,
}
#[unsafe(no_mangle)]
pub extern "C" fn rspack_loader_v1() -> *const Header {
  static HEADER: Header = Header {
    version: 2,
    size: size_of::<Header>(),
  };
  &raw const HEADER
}
