//! Private in-process SWC Next 0.11.0 snapshot. Not a cache format.
//! Node indices (including detached nodes) stay stable across the round trip.
use std::mem::size_of_val;

use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{AstCtx, Comment, ffi::ast};

use super::SnapshotSource;

#[derive(PartialEq, Eq)]
pub struct FrozenProgram {
  source: SnapshotSource,
  utf16_len: usize,
  buf: Box<[u8]>,
  comments: Box<[Comment]>,
}

impl FrozenProgram {
  pub fn freeze(mut tree: AstCtx<'_>, source: SnapshotSource) -> Option<Self> {
    if !std::ptr::eq(tree.source(), &*source) && tree.source() != &*source {
      return None;
    }
    // This wire format only supports a program root.
    tree.root_program();
    let comments = tree.comments().into();
    tree.with_mut(|ast| ast.clear_attached_comments());
    let utf16_len = source.encode_utf16().count();
    let mut buf = vec![0u8; ast::buffer_size(&tree, &[])].into_boxed_slice();
    assert_eq!(
      ast::serialize_into(&tree, &[], &mut buf, utf16_len),
      buf.len()
    );
    Some(Self {
      source,
      utf16_len,
      buf,
      comments,
    })
  }

  pub fn thaw_in<'a>(&'a self, allocator: &'a Allocator) -> AstCtx<'a> {
    // SAFETY: Same-version in-process roundtrip, like SWC's deserialize_owned_unicode_and_mutation.
    // No external buffers or replacement text. No comments or diagnostics on the wire.
    let mut ctx = unsafe {
      ast::deserialize_owned_with_source(&self.buf, &self.source, self.utf16_len, allocator)
    }
    .expect("valid same-version internal program snapshot");
    if !self.comments.is_empty() {
      let mut comments = allocator.vec();
      comments.extend_from_slice_copy(&self.comments);
      // SAFETY: The original parser's comment records index the identical source and node rows.
      unsafe { ctx.ast_mut() }.set_attached_comments(comments);
    }
    ctx
  }
  pub fn wire_bytes(&self) -> &[u8] {
    &self.buf
  }
  pub fn source_len(&self) -> usize {
    self.source.len()
  }
  pub fn retained_bytes(&self) -> usize {
    size_of_val(self) + self.buf.len() + size_of_val(&*self.comments)
  }
}
