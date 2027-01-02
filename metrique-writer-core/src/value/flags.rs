// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

use std::any::Any;
use std::fmt::Debug;

/// A trait to define options that can be passed to a metric. This
/// is basically a fancier `Any`, the formatter implementation should downcast
/// this to what it cares about.
pub trait MetricOptions: Any + Debug + Send + Sync {
    /// Try and merge this with another MetricOptions. Return None if merging is not supported
    ///
    /// Options of different types don't need to support merging, [`MetricFlags`] keeps
    /// them side by side.
    ///
    /// This is currently an unstable detail and might change in future versions.
    /// Code that wants to work on future versions of Metrique should avoid working with it.
    #[doc(hidden)]
    fn try_merge(&self, _other: &dyn MetricOptions) -> Option<MetricFlags<'static>> {
        None
    }
}

/// A flag indicating that this metric represents a distribution (histogram).
///
/// Formatters can use this to always display percentiles, even when there is
/// only a single observation in the current batch.
#[derive(Debug)]
pub struct Distribution;
impl MetricOptions for Distribution {}

/// Contains a set of options that describe the implementation of a metric
///
/// This is a "semi-opaque" struct. The idea is that code that just uses `fn metric`
/// rather than manipulating flags does not need to see the representation,
/// and therefore will not be broken if there is a change of representation.
///
/// Code that manipulates metric flags itself - format implementations - will
/// be broken, but that is much less code.
#[derive(Copy, Clone, Debug)]
pub struct MetricFlags<'a>(
    // Each format looks up its own options, so a metric can carry unrelated options from
    // several sources at once. Invariant: the used slots come first.
    [Option<&'a dyn MetricOptions>; MAX_OPTIONS],
);

/// The number of unrelated options a metric can carry. There is normally at most one per
/// format, plus [`Distribution`].
const MAX_OPTIONS: usize = 4;

impl<'a> MetricFlags<'a> {
    /// Create an empty set of [MetricFlags]
    pub const fn empty() -> Self {
        Self([None; MAX_OPTIONS])
    }

    /// Create a new MetricFlags from a set of flags.
    pub const fn upcast<T: MetricOptions>(t: &'a T) -> Self {
        MetricFlags([Some(t), None, None, None])
    }

    /// Replace an empty set of flags. Panics if there are flags set, use [`Self::try_merge`]
    /// to combine flags.
    pub const fn merge_assert_none(&self, other: MetricFlags<'a>) -> Self {
        assert!(self.0[0].is_none(), "flags can only be set once");
        other
    }

    /// Merge this set of flags with another set of flags.
    ///
    /// Options of different types are all kept, and can each be retrieved with
    /// [`Self::downcast`].
    ///
    /// Panics if both sets contain options of the same type that can't be merged, or if there
    /// are more than 4 different types of options.
    pub fn try_merge(&self, other: MetricFlags<'a>) -> Self {
        other.options().fold(*self, Self::merge_option)
    }

    fn merge_option(mut self, other: &'a dyn MetricOptions) -> Self {
        let merged = self
            .options()
            .enumerate()
            .find_map(|(i, options)| Some((i, options.try_merge(other)?)));
        if let Some((i, merged)) = merged {
            // the merged options replace both of the original ones
            let rest = self.options().enumerate().filter(|(j, _)| *j != i);
            return rest.fold(merged, |flags, (_, options)| flags.merge_option(options));
        }

        let type_id = (other as &dyn Any).type_id();
        let same_type = self.options().any(|x| (x as &dyn Any).type_id() == type_id);
        match self.0.iter_mut().find(|slot| slot.is_none()) {
            Some(slot) if !same_type => *slot = Some(other),
            _ => panic!("unable to merge"),
        }
        self
    }

    fn options(&self) -> impl Iterator<Item = &'a dyn MetricOptions> + use<'a> {
        self.0.into_iter().flatten()
    }

    /// Downcast this set of flags to a particular flag type
    pub fn downcast<T: MetricOptions>(&self) -> Option<&'a T> {
        self.options().find_map(|x| (x as &dyn Any).downcast_ref())
    }
}

#[cfg(test)]
mod test {
    use std::any::Any;

    use crate::value::{Distribution, MetricFlags, MetricOptions};

    /// Has no support for merging with another option of its own type
    #[derive(Debug)]
    struct Unmergeable;
    impl MetricOptions for Unmergeable {}

    /// Merges with its own type by keeping the larger value
    #[derive(Debug)]
    struct Max(u32);
    impl MetricOptions for Max {
        fn try_merge(&self, other: &dyn MetricOptions) -> Option<MetricFlags<'static>> {
            let other = (other as &dyn Any).downcast_ref::<Max>()?;
            Some(MetricFlags::upcast(match self.0.max(other.0) {
                1 => &Max(1),
                2 => &Max(2),
                _ => &Max(3),
            }))
        }
    }

    #[test]
    #[should_panic]
    fn test_try_merge_panic() {
        #[derive(Debug)]
        struct MyOptions;
        impl super::MetricOptions for MyOptions {}
        let m = MetricFlags::upcast(&MyOptions);
        m.merge_assert_none(m); // panics
    }

    #[test]
    fn test_try_merge_keeps_unrelated_options() {
        let flags = MetricFlags::upcast(&Distribution)
            .try_merge(MetricFlags::upcast(&Max(1)))
            .try_merge(MetricFlags::upcast(&Unmergeable))
            .try_merge(MetricFlags::upcast(&Max(3)))
            .try_merge(MetricFlags::empty());
        assert!(flags.downcast::<Distribution>().is_some());
        assert!(flags.downcast::<Unmergeable>().is_some());
        assert_eq!(flags.downcast::<Max>().unwrap().0, 3);

        // options are also kept when they are merged as a group
        let flags = MetricFlags::upcast(&Max(2)).try_merge(flags);
        assert!(flags.downcast::<Distribution>().is_some());
        assert!(flags.downcast::<Unmergeable>().is_some());
        assert_eq!(flags.downcast::<Max>().unwrap().0, 3);
    }

    #[test]
    #[should_panic(expected = "unable to merge")]
    fn test_try_merge_same_type_without_merge_support() {
        MetricFlags::upcast(&Unmergeable)
            .try_merge(MetricFlags::upcast(&Distribution))
            .try_merge(MetricFlags::upcast(&Unmergeable));
    }

    #[test]
    #[should_panic]
    fn test_try_merge_matrix() {
        #[derive(Debug)]
        struct MyOptions {
            order: u32,
        }
        impl super::MetricOptions for MyOptions {
            fn try_merge(&self, other: &dyn super::MetricOptions) -> Option<MetricFlags<'static>> {
                assert!(
                    self.order == 0
                        && (other as &dyn Any)
                            .downcast_ref::<MyOptions>()
                            .unwrap()
                            .order
                            == 1
                );
                Some(&MyOptions { order: 2 });
                None
            }
        }
        let zero = MetricFlags::upcast(&MyOptions { order: 0 });
        let one = MetricFlags::upcast(&MyOptions { order: 1 });
        assert_eq!(
            MetricFlags::empty()
                .merge_assert_none(one)
                .downcast::<MyOptions>()
                .unwrap()
                .order,
            1
        );
        assert_eq!(
            one.merge_assert_none(MetricFlags::empty())
                .downcast::<MyOptions>()
                .unwrap()
                .order,
            1
        );
        assert_eq!(
            zero.merge_assert_none(one)
                .downcast::<MyOptions>()
                .unwrap()
                .order,
            2
        );
    }
}
