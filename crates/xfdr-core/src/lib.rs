//! The engine of Xfeatures Disk Recovery.
//!
//! It finds deleted files on NTFS, FAT, exFAT, ext2/3/4, XFS and Btrfs, files
//! without any metadata by their content, and volumes that disappeared from
//! the partition table. A source is only ever read: see [`source`].
//!
//! ```no_run
//! use xfdr_core::{scan::{Scan, ScanOptions}, source::Media};
//!
//! let scan = Scan::new(Media::open("disk.img")?, ScanOptions::default());
//! scan.run()?;
//! for e in scan.entries.read().unwrap().iter() {
//!     println!("{} {:?}", e.path(), e.quality);
//! }
//! # Ok::<(), xfdr_core::error::Error>(())
//! ```

/// The same version for programs built on this crate.
pub use rayon;

pub mod alloc;
pub mod assess;
pub mod bytes;
pub mod carve;
pub mod category;
pub mod codec;
pub mod content;
pub mod control;
pub mod device;
pub mod entry;
pub mod error;
pub mod events;
pub mod filter;
pub mod fs;
pub mod guard;
pub mod health;
pub mod imaging;
pub mod inspect;
pub mod partition;
pub mod preview;
pub mod recover;
pub mod report;
pub mod scan;
pub mod service;
pub mod session;
pub mod source;
pub mod summary;
pub mod text;
