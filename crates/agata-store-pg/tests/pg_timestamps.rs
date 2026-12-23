//! `timestamptz` and back (ADR-0035).

mod common;

use agata_store_pg::timestamptz;
use common::plain_connection;
use sqlx::Row;

/// Each instant, what comes back, and what the database has stored.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn timestamps_keep_microseconds() {
    let cases = [
        ("0001-01-01T00:00:00Z", "0001-01-01T00:00:00Z"),
        ("0001-01-01T00:00:00.000001Z", "0001-01-01T00:00:00.000001Z"),
        ("9999-12-30T21:59:59.999999Z", "9999-12-30T21:59:59.999999Z"),
        ("2026-12-23T12:34:56.123456Z", "2026-12-23T12:34:56.123456Z"),
        ("1969-12-31T23:59:59.999999Z", "1969-12-31T23:59:59.999999Z"),
        // Nanoseconds are cut off, before and after 1970 and 2000.
        (
            "2026-12-23T12:34:56.123456999Z",
            "2026-12-23T12:34:56.123456Z",
        ),
        (
            "9999-12-30T21:59:59.999999999Z",
            "9999-12-30T21:59:59.999999Z",
        ),
        (
            "1999-12-31T23:59:59.999999999Z",
            "1999-12-31T23:59:59.999999Z",
        ),
        (
            "1969-12-31T23:59:59.999999001Z",
            "1969-12-31T23:59:59.999999Z",
        ),
        ("0001-01-01T00:00:00.000000999Z", "0001-01-01T00:00:00Z"),
    ];
    let mut connection = plain_connection().await;
    for (sent, expected) in cases {
        let sent: jiff::Timestamp = sent.parse().expect("a timestamp");
        let expected: jiff::Timestamp = expected.parse().expect("a timestamp");
        let row = sqlx::query("SELECT $1::timestamptz AS at, $1 = $2::text::timestamptz AS same")
            .bind(timestamptz(sent))
            .bind(expected.to_string())
            .fetch_one(&mut connection)
            .await
            .expect("a row");
        let back = row.get::<jiff_sqlx::Timestamp, _>("at").to_jiff();
        assert_eq!(back, expected, "{sent}");
        assert!(row.get::<bool, _>("same"), "{sent} in the database");
    }
}
