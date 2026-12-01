// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

#[cfg(any(feature = "metrics-rs-024", feature = "metrics-rs-025"))]
macro_rules! impl_units {
    ($module:ident, $metrics:ident) => {
        pub(crate) mod $module {
            use metrique_writer_core::unit::{NegativeScale, PositiveScale};
            use $metrics::Unit;

            pub(crate) fn to_metrique_unit(unit: Option<Unit>) -> metrique_writer_core::Unit {
                match unit {
                    Some(u) => match u {
                        Unit::Count => metrique_writer_core::Unit::Count,
                        Unit::Percent => metrique_writer_core::Unit::Percent,
                        Unit::Seconds => metrique_writer_core::Unit::Second(NegativeScale::One),
                        Unit::Milliseconds => {
                            metrique_writer_core::Unit::Second(NegativeScale::Milli)
                        }
                        Unit::Microseconds => {
                            metrique_writer_core::Unit::Second(NegativeScale::Micro)
                        }
                        Unit::Nanoseconds => metrique_writer_core::Unit::Custom("Nanoseconds"),
                        Unit::Tebibytes => metrique_writer_core::Unit::Custom("Tebibytes"),
                        Unit::Gibibytes => metrique_writer_core::Unit::Custom("Gibibytes"),
                        Unit::Mebibytes => metrique_writer_core::Unit::Custom("Mebibytes"),
                        Unit::Kibibytes => metrique_writer_core::Unit::Custom("Kibibytes"),
                        Unit::Bytes => metrique_writer_core::Unit::Byte(PositiveScale::One),
                        Unit::TerabitsPerSecond => {
                            metrique_writer_core::Unit::BitPerSecond(PositiveScale::Tera)
                        }
                        Unit::GigabitsPerSecond => {
                            metrique_writer_core::Unit::BitPerSecond(PositiveScale::Giga)
                        }
                        Unit::MegabitsPerSecond => {
                            metrique_writer_core::Unit::BitPerSecond(PositiveScale::Mega)
                        }
                        Unit::KilobitsPerSecond => {
                            metrique_writer_core::Unit::BitPerSecond(PositiveScale::Kilo)
                        }
                        Unit::BitsPerSecond => {
                            metrique_writer_core::Unit::BitPerSecond(PositiveScale::One)
                        }
                        Unit::CountPerSecond => metrique_writer_core::Unit::Custom("Count/Second"),
                    },
                    None => metrique_writer_core::Unit::None,
                }
            }
        }
    };
}

#[cfg(feature = "metrics-rs-024")]
impl_units!(v024, metrics_024);
#[cfg(feature = "metrics-rs-025")]
impl_units!(v025, metrics_025);

#[cfg(test)]
mod test {
    use super::v024::to_metrique_unit;
    use metrique_writer_core::unit::{NegativeScale, PositiveScale};

    #[test]
    fn test_to_metrique_unit() {
        let map = [
            (metrique_writer_core::Unit::Count, metrics_024::Unit::Count),
            (
                metrique_writer_core::Unit::Percent,
                metrics_024::Unit::Percent,
            ),
            (
                metrique_writer_core::Unit::Second(NegativeScale::Micro),
                metrics_024::Unit::Microseconds,
            ),
            (
                metrique_writer_core::Unit::Second(NegativeScale::Milli),
                metrics_024::Unit::Milliseconds,
            ),
            (
                metrique_writer_core::Unit::Custom("Nanoseconds"),
                metrics_024::Unit::Nanoseconds,
            ),
            (
                metrique_writer_core::Unit::Second(NegativeScale::One),
                metrics_024::Unit::Seconds,
            ),
            (
                metrique_writer_core::Unit::Byte(PositiveScale::One),
                metrics_024::Unit::Bytes,
            ),
            (
                metrique_writer_core::Unit::Custom("Kibibytes"),
                metrics_024::Unit::Kibibytes,
            ),
            (
                metrique_writer_core::Unit::Custom("Mebibytes"),
                metrics_024::Unit::Mebibytes,
            ),
            (
                metrique_writer_core::Unit::Custom("Gibibytes"),
                metrics_024::Unit::Gibibytes,
            ),
            (
                metrique_writer_core::Unit::Custom("Tebibytes"),
                metrics_024::Unit::Tebibytes,
            ),
            (
                metrique_writer_core::Unit::Byte(PositiveScale::One),
                metrics_024::Unit::Bytes,
            ),
            (
                metrique_writer_core::Unit::BitPerSecond(PositiveScale::One),
                metrics_024::Unit::BitsPerSecond,
            ),
            (
                metrique_writer_core::Unit::BitPerSecond(PositiveScale::Kilo),
                metrics_024::Unit::KilobitsPerSecond,
            ),
            (
                metrique_writer_core::Unit::BitPerSecond(PositiveScale::Mega),
                metrics_024::Unit::MegabitsPerSecond,
            ),
            (
                metrique_writer_core::Unit::BitPerSecond(PositiveScale::Giga),
                metrics_024::Unit::GigabitsPerSecond,
            ),
            (
                metrique_writer_core::Unit::BitPerSecond(PositiveScale::Tera),
                metrics_024::Unit::TerabitsPerSecond,
            ),
            (
                metrique_writer_core::Unit::Custom("Count/Second"),
                metrics_024::Unit::CountPerSecond,
            ),
        ];
        assert_eq!(to_metrique_unit(None), metrique_writer_core::Unit::None);
        for (metrique_unit, metrics_unit) in map {
            assert_eq!(to_metrique_unit(Some(metrics_unit)), metrique_unit);
        }
    }
}
