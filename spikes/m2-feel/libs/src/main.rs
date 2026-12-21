use bigdecimal::{BigDecimal, Context, RoundingMode};
use std::{hint::black_box, num::NonZeroU64, str::FromStr, time::Instant};
fn main() {
    let ctx = Context::new(NonZeroU64::new(34).unwrap(), RoundingMode::HalfEven);
    let b = |s: &str| BigDecimal::from_str(s).unwrap();
    let r = |v: BigDecimal| v.with_precision_round(NonZeroU64::new(34).unwrap(), RoundingMode::HalfEven);
    println!("big 1/3        {}", r(b("1") / b("3")));
    println!("big 2/3        {}", r(b("2") / b("3")));
    println!("big .1+.2      {}", r(b("0.1") + b("0.2")));
    println!("big 34 digits  {}", r(b("1234567890123456789012345678901234") + b("0")));
    println!("big sqrt 2     {:?}", b("2").sqrt_with_context(&ctx).map(|v| v.to_string()));
    let t = Instant::now();
    let v = r(b("1e6144") + b("1e-6143"));
    println!("big worst add  {} digits in {:?}", v.digits(), t.elapsed());
    let (x, y) = (b("1234.5678"), b("9.87654321"));
    let t = Instant::now();
    for _ in 0..100_000 { black_box(r(black_box(&x) * black_box(&y))); }
    println!("big mul+round  {:?}/op", t.elapsed() / 100_000);
    let t = Instant::now();
    for _ in 0..20_000 { black_box(r(black_box(&x) / black_box(&y))); }
    println!("big div+round  {:?}/op", t.elapsed() / 20_000);
    use rust_decimal::Decimal;
    println!("rd 1/3         {}", Decimal::ONE / Decimal::from(3));
    println!("rd 34 digits   {:?}", Decimal::from_str_exact("1234567890123456789012345678901234"));
    println!("rd 1e30        {:?}", Decimal::from_scientific("1e30"));
    use jiff::{civil, tz::TimeZone};
    println!("jiff 9999      {:?}", civil::Date::new(9999, 12, 31));
    println!("jiff 10000     {:?}", civil::Date::new(10000, 1, 1).is_err());
    let berlin = TimeZone::get("Europe/Berlin");
    println!("jiff berlin    {:?}", berlin.is_ok());
    if let Ok(tz) = berlin {
        let gap = civil::date(2026, 3, 29).at(2, 30, 0, 0);
        println!("jiff DST gap   {:?}", tz.to_ambiguous_zoned_datetime(gap).compatible().map(|z| z.to_string()));
    }
}
