//! Файловые адаптеры: content-addressed хранилище блобов.

pub mod blobstore;

pub use blobstore::{BlobFile, BlobRef, BlobStore};
