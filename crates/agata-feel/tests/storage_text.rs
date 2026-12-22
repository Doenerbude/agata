//! Text forms for storing values (ADR-0034 point 7, ADR-0048).

use agata_feel::{DateTime, Number, Time};

#[test]
fn exact_parsing_keeps_every_digit() {
    let digits = "1234567890.123456789012345678901234";
    for text in ["0", "-0.000", "0.1", "1e6144", "1e-6143", digits] {
        let exact = Number::parse_exact(text).unwrap();
        assert_eq!(exact, text.parse().unwrap(), "{text}");
    }
    // Zeros around the significant digits do not count.
    let padded = format!("000{}{}", "1".repeat(34), "0".repeat(10));
    assert!(Number::parse_exact(&padded).is_ok());
}

#[test]
fn exact_parsing_rejects_what_would_change() {
    let too_long = "1".repeat(35);
    let fraction = format!("0.{}", "1".repeat(35));
    // Rounding, underflow to zero, overflow and no number at all.
    for text in [&too_long, &fraction, "1e-7000", "1e7000", "one", ""] {
        assert!(Number::parse_exact(text).is_err(), "{text}");
    }
}

#[test]
fn iso_8601_date_times_have_an_offset_instead_of_a_zone_name() {
    for (input, expected) in [
        (
            "2026-07-01T10:00:00@Europe/Berlin",
            "2026-07-01T10:00:00+02:00",
        ),
        (
            "2026-01-01T10:00:00@Europe/Berlin",
            "2026-01-01T10:00:00+01:00",
        ),
        ("2026-01-01T10:00:00@Etc/UTC", "2026-01-01T10:00:00Z"),
        ("2026-01-01T10:00:00.5-03:30", "2026-01-01T10:00:00.5-03:30"),
        ("2026-01-01T10:00:00", "2026-01-01T10:00:00"),
    ] {
        let date_time: DateTime = input.parse().unwrap();
        assert_eq!(date_time.to_iso8601().as_deref(), Some(expected), "{input}");
    }
}

#[test]
fn iso_8601_times_need_an_offset_that_never_changes() {
    for (input, expected) in [
        ("10:00:00", Some("10:00:00")),
        ("10:00:00+02:00", Some("10:00:00+02:00")),
        ("10:00:00@Etc/UTC", Some("10:00:00Z")),
        ("10:00:00@Europe/Berlin", None),
    ] {
        let time: Time = input.parse().unwrap();
        assert_eq!(time.to_iso8601().as_deref(), expected, "{input}");
    }
}

/// ADR-0048 point 4: FEEL reads offsets of up to 14 hours. Both zones had a
/// local mean time further from UTC.
#[test]
fn an_offset_that_cannot_be_read_back_has_no_iso_8601_text() {
    for input in [
        "1800-01-01T00:00:00@Asia/Manila",
        "1850-01-01T00:00:00@America/Juneau",
    ] {
        let date_time: DateTime = input.parse().unwrap();
        assert_eq!(date_time.to_iso8601(), None, "{input}");
    }
}

#[test]
fn every_iso_8601_text_reads_back_as_the_same_instant() {
    let zone = "Z".parse().unwrap();
    let dates = [
        "-9999-01-01",
        "-0044-03-15",
        "0000-02-29",
        "1700-06-01",
        "1800-01-01",
        "1850-01-01",
        "1883-11-18",
        "1900-01-01",
        "1920-05-01",
        "1945-09-01",
        "1972-01-07",
        "2026-03-29",
        "2026-10-25",
        "2100-07-01",
        "9999-12-31",
    ];
    let names: Vec<String> = jiff::tz::TimeZoneDatabase::bundled()
        .available()
        .map(|name| name.to_string())
        .collect();
    assert!(names.len() > 400);
    for name in &names {
        for date in dates {
            for time in ["00:00:00", "02:30:00", "23:59:59.999999999"] {
                let input = format!("{date}T{time}@{name}");
                // `Etc/Unknown` and times beyond the calendar are no values.
                let Ok(original) = input.parse::<DateTime>() else {
                    continue;
                };
                let Some(text) = original.to_iso8601() else {
                    continue;
                };
                let back: DateTime = text.parse().expect(&input);
                assert_eq!(back.unix_time(&zone), original.unix_time(&zone), "{input}");
            }
        }
    }
}
