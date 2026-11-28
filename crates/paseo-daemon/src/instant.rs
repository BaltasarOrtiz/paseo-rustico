//! Comparing the instants this daemon writes and reads.
//!
//! Every timestamp on the wire is RFC-3339, but not every writer spells one the same way: this daemon
//! writes microseconds, a hand-written record may carry none, and another writer may name the moment
//! in another offset. Comparing that text compares where the `Z` falls, which is not the order of the
//! moments, so the one comparison everything here uses parses first.

use std::cmp::Ordering;

use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

/// An RFC-3339 instant, or `None` when the value is not one.
#[must_use]
pub fn parse(value: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(value, &Rfc3339).ok()
}

/// Orders two instants by the moment they name.
///
/// A value that does not parse falls back to comparing the raw text, so the answer is total,
/// deterministic and never panics: a record with a timestamp this daemon cannot read still sorts,
/// it just sorts as text.
#[must_use]
pub fn compare(left: &str, right: &str) -> Ordering {
    match (parse(left), parse(right)) {
        (Some(left), Some(right)) => left.cmp(&right),
        _ => left.cmp(right),
    }
}

#[cfg(test)]
mod tests {
    use super::compare;

    use std::cmp::Ordering;

    #[test]
    fn a_fraction_comes_after_the_second_it_falls_in() {
        assert_eq!(
            compare("2026-11-28T10:00:00.500Z", "2026-11-28T10:00:00Z"),
            Ordering::Greater
        );
    }

    #[test]
    fn an_offset_is_read_as_the_moment_it_names() {
        // 09:30 at -02:00 is 11:30 UTC, later than 10:00 UTC, though it sorts below it as text.
        assert_eq!(
            compare("2026-11-28T09:30:00-02:00", "2026-11-28T10:00:00Z"),
            Ordering::Greater
        );
    }

    #[test]
    fn an_unreadable_value_still_gets_an_answer() {
        assert_eq!(
            compare("yesterday", "2026-11-28T10:00:00Z"),
            Ordering::Greater
        );
        assert_eq!(compare("yesterday", "yesterday"), Ordering::Equal);
        assert_eq!(compare("Y", "y"), Ordering::Less);
    }
}
