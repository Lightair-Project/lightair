//! Numbers, dates and times as the language in use writes them (its digits, separators,
//! grouping, date order, month names and calendar: CLDR's, through ICU4X), and durations through
//! each language's own messages (`duration-*` in its `.ftl`).

// ready for the strings that move over (docs/plans/localisation.md); none use them yet
#![allow(dead_code)]

use std::cell::RefCell;

use fluent_bundle::FluentValue;
use fluent_bundle::types::FluentNumber;
use icu_datetime::DateTimeFormatter;
use icu_datetime::fieldsets::{T, YMD, YMDT};
use icu_datetime::input::{Date, DateTime, Time};
use icu_decimal::DecimalFormatter;
use icu_decimal::input::Decimal;
use icu_decimal::options::GroupingStrategy;
use icu_locale_core::Locale;

/// The formatters for the language in use, made once per language (made again after a switch:
/// [`super::generation`]).
struct Formatters {
    generation: u64,
    grouped: Option<DecimalFormatter>,
    plain: Option<DecimalFormatter>,
    date: Option<DateTimeFormatter<YMD>>,
    date_time: Option<DateTimeFormatter<YMDT>>,
    time: Option<DateTimeFormatter<T>>,
}

thread_local! {
    static FORMATTERS: RefCell<Option<Formatters>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&Formatters) -> R) -> R {
    FORMATTERS.with(|cell| {
        let generation = super::generation();
        let mut slot = cell.borrow_mut();
        if slot.as_ref().is_none_or(|f| f.generation != generation) {
            let locale = Locale::try_from_str(&super::locale()).unwrap_or(icu_locale_core::locale!("en"));
            let decimal = |grouping| DecimalFormatter::try_new((&locale).into(), grouping).ok();
            *slot = Some(Formatters {
                generation,
                grouped: decimal(GroupingStrategy::Auto.into()),
                plain: decimal(GroupingStrategy::Never.into()),
                date: DateTimeFormatter::try_new((&locale).into(), YMD::medium()).ok(),
                date_time: DateTimeFormatter::try_new((&locale).into(), YMD::medium().with_time_hm()).ok(),
                time: DateTimeFormatter::try_new((&locale).into(), T::hm()).ok(),
            });
        }
        f(slot.as_ref().expect("just made"))
    })
}

/// A decimal written out in full ("1234.5"), for the formatter.
fn decimal_of(text: &str) -> Option<Decimal> {
    Decimal::try_from_str(text).ok()
}

/// A whole number: "1,234" in English, "1.234" in Indonesian, "১,২৩৪" in Bengali.
pub fn integer(n: i64) -> String {
    let d = Decimal::from(n);
    with(|f| f.grouped.as_ref().map_or_else(|| n.to_string(), |g| g.format(&d).to_string()))
}

/// A number with exactly `fraction_digits` digits after the separator: "1,234.50", "1.234,50".
pub fn decimal(n: f64, fraction_digits: usize) -> String {
    let text = format!("{n:.fraction_digits$}");
    let Some(d) = decimal_of(&text) else { return text };
    with(|f| f.grouped.as_ref().map_or(text.clone(), |g| g.format(&d).to_string()))
}

/// A duration in hours, minutes and seconds, as the language says them ("1 h 5 min",
/// "1 j 5 mnt"); the largest two units that aren't zero.
pub fn duration(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        super::t!("duration-hm", hours = h, minutes = m)
    } else if m > 0 {
        super::t!("duration-ms", minutes = m, seconds = s)
    } else {
        super::t!("duration-s", seconds = s)
    }
}

/// A day: "20 Dec 2026", "20 Des 2026", in the language's own calendar where it uses another.
pub fn date(day: chrono::NaiveDate) -> String {
    use chrono::Datelike;
    let Ok(d) = Date::try_new_iso(day.year(), day.month() as u8, day.day() as u8) else { return day.to_string() };
    with(|f| f.date.as_ref().map_or_else(|| day.to_string(), |fmt| fmt.format(&d).to_string()))
}

/// A day and its time to the minute: "20 Dec 2026, 14:05".
pub fn date_time(at: chrono::NaiveDateTime) -> String {
    use chrono::{Datelike, Timelike};
    let input = Date::try_new_iso(at.year(), at.month() as u8, at.day() as u8)
        .ok()
        .zip(Time::try_new(at.hour() as u8, at.minute() as u8, at.second() as u8, 0).ok())
        .map(|(date, time)| DateTime { date, time });
    let Some(input) = input else { return at.to_string() };
    with(|f| f.date_time.as_ref().map_or_else(|| at.to_string(), |fmt| fmt.format(&input).to_string()))
}

/// A time of day to the minute: "14:05", "2:05 PM".
pub fn time(at: chrono::NaiveTime) -> String {
    use chrono::Timelike;
    let Ok(t) = Time::try_new(at.hour() as u8, at.minute() as u8, at.second() as u8, 0) else { return at.to_string() };
    with(|f| f.time.as_ref().map_or_else(|| at.to_string(), |fmt| fmt.format(&t).to_string()))
}

/// Fluent's numbers (a placeholder given a number, or `NUMBER()`) written as the language in use
/// writes them; `None` leaves other values as Fluent writes them.
pub(super) fn fluent_value<M>(value: &FluentValue, _: &M) -> Option<String> {
    let FluentValue::Number(FluentNumber { value, options }) = value else { return None };
    let mut text = match options.maximum_fraction_digits {
        Some(max) => format!("{value:.max$}"),
        None => value.to_string(),
    };
    if let Some(max) = options.maximum_fraction_digits
        && max > 0
        && text.contains('.')
    {
        // "1.50" with at most two digits but at least none: "1.5"
        let min = options.minimum_fraction_digits.unwrap_or(0);
        let (whole, fraction) = text.split_once('.').expect("has a separator");
        let keep = fraction.trim_end_matches('0').len().max(min);
        text = if keep == 0 { whole.to_string() } else { format!("{whole}.{}", &fraction[..keep]) };
    }
    if let Some(min) = options.minimum_fraction_digits {
        let have = text.split_once('.').map_or(0, |(_, f)| f.len());
        if have < min {
            if have == 0 {
                text.push('.');
            }
            text.extend(std::iter::repeat_n('0', min - have));
        }
    }
    let d = decimal_of(&text)?;
    with(|f| {
        let formatter = if options.use_grouping { f.grouped.as_ref() } else { f.plain.as_ref() };
        formatter.map(|fmt| fmt.format(&d).to_string())
    })
}
