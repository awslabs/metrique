// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

#![deny(missing_docs)]
#![doc = include_str!("../README.md")]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(feature = "metrics-rs")]
mod metrics_rs;

pub use metrique_writer_core::entry::{BoxEntry, Entry, EntryConfig, EntryWriter};
pub use metrique_writer_core::global::GlobalEntrySink;
pub use metrique_writer_core::sink::{AnyEntrySink, BoxEntrySink, EntrySink};
pub use metrique_writer_core::stream::{EntryIoStream, IoStreamError};
pub use metrique_writer_core::unit::{Convert, Unit};
pub use metrique_writer_core::value::{
    Distribution, MetricFlags, MetricValue, Observation, Value, ValueWriter,
};
pub use metrique_writer_core::{
    Descriptors, FieldShape, KnownShape, ShapeRef, ValidationError, ValidationErrorBuilder,
};
pub use metrique_writer_macro::Entry;

pub use crate::sink::AttachGlobalEntrySinkExt;

pub mod entry;
pub mod format;
#[cfg(feature = "tracing-subscriber-03")]
pub mod in_memory;
pub mod rate_limit;
pub mod sample;
pub mod sink;
pub mod stream;
#[cfg(feature = "test-util")]
pub mod test_util;
pub mod value;

#[doc(hidden)]
pub use metrique_writer_core as core;

pub use format::FormatExt;
pub use metrique_writer_core::global::{AttachGlobalEntrySink, ShutdownFn};
pub use metrique_writer_core::quantize;
pub use metrique_writer_core::unit;
pub use stream::EntryIoStreamExt;

pub(crate) type CowStr = std::borrow::Cow<'static, str>;
