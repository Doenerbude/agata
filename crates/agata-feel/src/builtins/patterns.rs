//! `matches`, `replace` and `split` (DMN 1.3 §10.3.4.3) with the regular
//! expressions of XPath and XQuery, run by the `regex` crate in linear time.

mod syntax;

use regex::{Match, Regex, RegexBuilder};

use self::syntax::Translated;
use super::{Call, Failure, Function, Reason, Signature};
use crate::eval::WarningKind;
use crate::limits::LimitExceeded;
use crate::value::{BASE_WEIGHT, List, Value};

/// Steps to compile a pattern, more for each of its atoms, and more for each
/// Unicode class in it, repeated ones counted out: each takes kilobytes and the
/// time to build them.
const COMPILE_STEPS: usize = 100;
const ATOM_STEPS: usize = 10;
const CLASS_STEPS: usize = 1000;

/// The memory for the states that a search has built, and how deeply the
/// translated pattern may be nested. Both are the defaults of `regex`, set so
/// that they stay.
const DFA_SIZE_LIMIT: usize = 2 * 1024 * 1024;
const NEST_LIMIT: u32 = 250;

/// How many bytes of input one step pays for when a search after a match may
/// read all of them again.
const BYTES_PER_RESCAN_STEP: usize = 64;

pub(super) static FUNCTIONS: &[Function] = &[
    Function {
        name: "matches",
        signatures: &[Signature {
            parameters: &["input", "pattern", "flags"],
            optional: 1,
            variadic: false,
        }],
        run: |arguments, call| match arguments {
            [input, pattern] => matches(input, pattern, &Value::Null, call),
            [input, pattern, flags] => matches(input, pattern, flags, call),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "replace",
        signatures: &[Signature {
            parameters: &["input", "pattern", "replacement", "flags"],
            optional: 1,
            variadic: false,
        }],
        run: |arguments, call| match arguments {
            [input, pattern, replacement] => {
                replace(input, pattern, replacement, &Value::Null, call)
            }
            [input, pattern, replacement, flags] => {
                replace(input, pattern, replacement, flags, call)
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "split",
        signatures: &[Signature::required(&["string", "delimiter"])],
        run: |arguments, call| match arguments {
            [Value::String(string), Value::String(delimiter)] => split(string, delimiter, call),
            _ => Err(Failure::TYPE),
        },
    },
];

fn matches(
    input: &Value,
    pattern: &Value,
    flags: &Value,
    call: &mut Call<'_>,
) -> Result<Value, Failure> {
    let (Value::String(input), Value::String(pattern)) = (input, pattern) else {
        return Err(Failure::TYPE);
    };
    let flags = Flags::read(flags, call)?;
    let pattern = Pattern::new(pattern, flags, &[], input, call)?;
    let found = pattern.regex.find(input);
    if let Some(found) = found {
        pattern.check_end(flags, input, found)?;
    }
    Ok(found.is_some().into())
}

/// A part of a replacement: text, or what a group has matched.
enum Part {
    Text(String),
    /// The position in the list of captured groups, from 1; 0 is the match.
    Group(usize),
}

fn replace(
    input: &Value,
    pattern: &Value,
    replacement: &Value,
    flags: &Value,
    call: &mut Call<'_>,
) -> Result<Value, Failure> {
    let (Value::String(input), Value::String(source), Value::String(replacement)) =
        (input, pattern, replacement)
    else {
        return Err(Failure::TYPE);
    };
    let flags = Flags::read(flags, call)?;
    call.pay(replacement.len())?;
    // The groups decide how `$12` is read, and those referred to are the
    // only ones that have to be captured.
    let groups = translate(source, flags, &[], call)?.groups;
    let (parts, captured) = parts(replacement, groups)?;
    let pattern = Pattern::new(source, flags, &captured, input, call)?;
    pattern.check_not_empty()?;

    let mut out = String::new();
    let mut end = 0;
    for found in pattern.regex.captures_iter(input) {
        let Some(whole) = found.get(0) else {
            break;
        };
        pattern.check_end(flags, input, whole)?;
        call.pay(parts.len())?;
        pattern.pay_rescan(input.len() - whole.end(), call)?;
        append(&mut out, &input[end..whole.start()], call)?;
        for part in &parts {
            let text = match part {
                Part::Text(text) => text,
                Part::Group(i) => found.get(*i).map_or("", |m| m.as_str()),
            };
            append(&mut out, text, call)?;
        }
        end = whole.end();
    }
    append(&mut out, &input[end..], call)?;
    Ok(Value::String(out.into()))
}

fn append(out: &mut String, part: &str, call: &mut Call<'_>) -> Result<(), Failure> {
    call.pay(part.len())?;
    call.check_string(out.len().saturating_add(part.len()))?;
    out.push_str(part);
    Ok(())
}

/// Reads `$N`, `\$` and `\\` in a replacement. `N` takes as many digits as
/// there are groups for; a single digit beyond them is empty. Also returns the
/// numbers of the groups that are referred to.
fn parts(replacement: &str, groups: usize) -> Result<(Vec<Part>, Vec<usize>), Failure> {
    let invalid = || no_value("cannot read this replacement");
    let mut parts = Vec::new();
    let mut captured = std::collections::BTreeSet::new();
    let mut text = String::new();
    let mut rest = replacement.chars().peekable();
    while let Some(c) = rest.next() {
        match c {
            '\\' => match rest.next() {
                Some(c @ ('\\' | '$')) => text.push(c),
                _ => return Err(invalid()),
            },
            '$' => {
                let mut digits = String::new();
                while let Some(digit) = rest.next_if(char::is_ascii_digit) {
                    digits.push(digit);
                }
                if digits.is_empty() {
                    return Err(invalid());
                }
                // Digits that would exceed the number of groups are text.
                let mut group: usize = 0;
                let mut used = 0;
                for digit in digits.bytes() {
                    let next = group
                        .saturating_mul(10)
                        .saturating_add(usize::from(digit - b'0'));
                    if used > 0 && next > groups {
                        break;
                    }
                    group = next;
                    used += 1;
                }
                if group <= groups {
                    if !text.is_empty() {
                        parts.push(Part::Text(std::mem::take(&mut text)));
                    }
                    if group > 0 {
                        captured.insert(group);
                    }
                    parts.push(Part::Group(group));
                }
                text.push_str(&digits[used..]);
            }
            c => text.push(c),
        }
    }
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
    let captured: Vec<_> = captured.into_iter().collect();
    for part in &mut parts {
        if let Part::Group(group) = part
            && *group > 0
        {
            *group = captured.partition_point(|g| g < group) + 1;
        }
    }
    Ok((parts, captured))
}

fn split(input: &str, delimiter: &str, call: &mut Call<'_>) -> Result<Value, Failure> {
    let pattern = Pattern::new(delimiter, Flags::default(), &[], input, call)?;
    pattern.check_not_empty()?;

    let mut entries = Vec::new();
    let mut weight = BASE_WEIGHT;
    let mut push = |entry: &str, call: &mut Call<'_>| -> Result<(), Failure> {
        call.pay(entry.len().saturating_add(1))?;
        weight = weight.saturating_add(BASE_WEIGHT + entry.len() as u64);
        if weight > call.limits.max_value_weight {
            return Err(LimitExceeded::ValueWeight.into());
        }
        entries.push(Value::from(entry));
        Ok(())
    };
    let mut end = 0;
    for found in pattern.regex.find_iter(input) {
        pattern.pay_rescan(input.len() - found.end(), call)?;
        push(&input[end..found.start()], call)?;
        end = found.end();
    }
    push(&input[end..], call)?;
    Ok(List::new(entries).into())
}

#[derive(Debug, Clone, Copy, Default)]
struct Flags {
    /// `s`: `.` also matches the line breaks `\n` and `\r`.
    dot_all: bool,
    /// `m`: `^` and `$` match at line breaks.
    multi_line: bool,
    /// `i`
    ignore_case: bool,
    /// `x`: white space outside classes is not part of the pattern.
    free_spacing: bool,
}

impl Flags {
    /// `null` is the same as no flags.
    fn read(value: &Value, call: &mut Call<'_>) -> Result<Self, Failure> {
        let text = match value {
            Value::Null => "",
            Value::String(text) => text,
            _ => return Err(Failure::TYPE),
        };
        call.pay(text.len())?;
        let mut flags = Self::default();
        for c in text.chars() {
            match c {
                's' => flags.dot_all = true,
                'm' => flags.multi_line = true,
                'i' => flags.ignore_case = true,
                'x' => flags.free_spacing = true,
                _ => return Err(no_value("does not know this flag")),
            }
        }
        Ok(flags)
    }
}

/// Translates a pattern, which is paid for first.
fn translate(
    source: &str,
    flags: Flags,
    captured: &[usize],
    call: &mut Call<'_>,
) -> Result<Translated, Failure> {
    if source.len() > call.limits.max_regex_size {
        return Err(LimitExceeded::RegexSize.into());
    }
    call.pay(source.len())?;
    syntax::translate(source, flags, captured, call)
}

/// A compiled pattern, with the steps to search an input already paid.
struct Pattern {
    regex: Regex,
    translated: Translated,
    /// The length of the pattern with its repetitions written out, once more
    /// for each captured group.
    cost: usize,
}

impl Pattern {
    fn new(
        source: &str,
        flags: Flags,
        captured: &[usize],
        input: &str,
        call: &mut Call<'_>,
    ) -> Result<Self, Failure> {
        let translated = translate(source, flags, captured, call)?;
        call.pay(
            translated
                .size
                .saturating_mul(ATOM_STEPS)
                .saturating_add(
                    translated
                        .classes
                        .saturating_add(translated.folds)
                        .saturating_mul(CLASS_STEPS),
                )
                .saturating_add(COMPILE_STEPS),
        )?;
        let cost = translated
            .size
            .max(source.len())
            .max(1)
            .saturating_mul(captured.len() + 1);
        call.pay(cost.saturating_mul(input.len().saturating_add(1)))?;
        let regex = RegexBuilder::new(&translated.regex)
            .case_insensitive(flags.ignore_case)
            .multi_line(flags.multi_line)
            .dot_matches_new_line(flags.dot_all)
            .size_limit(call.limits.max_regex_size)
            .dfa_size_limit(DFA_SIZE_LIMIT)
            .nest_limit(NEST_LIMIT)
            .build()
            .map_err(|e| match e {
                regex::Error::CompiledTooBig(_) => LimitExceeded::RegexSize.into(),
                _ => no_value("cannot use this pattern"),
            })?;
        Ok(Self {
            regex,
            translated,
            cost,
        })
    }

    /// With the flag `m`, XPath has neither a line start nor a line end after
    /// a final line break, and `regex` has both. Only a match that reaches
    /// that place can depend on it, and a `^` that leads an alternative only
    /// if the match starts there.
    fn check_end(&self, flags: Flags, input: &str, found: Match<'_>) -> Result<(), Failure> {
        let depends = self.translated.other_anchor && found.end() == input.len()
            || self.translated.leading_caret && found.start() == input.len();
        if flags.multi_line && input.ends_with('\n') && depends {
            return Err(no_value(
                "cannot decide `^` or `$` after a final line break",
            ));
        }
        Ok(())
    }

    /// XPath has no replacement or split at empty matches. Only anchors match
    /// in some places and not in others, and they all match the empty string.
    fn check_not_empty(&self) -> Result<(), Failure> {
        if self.regex.is_match("") {
            return Err(no_value("needs a pattern that does not match \"\""));
        }
        Ok(())
    }

    /// Finding every match can take quadratic time: each search may read on
    /// to the end of the input before it settles on a short match.
    fn pay_rescan(&self, rest: usize, call: &mut Call<'_>) -> Result<(), LimitExceeded> {
        call.pay(self.cost.saturating_mul(rest) / BYTES_PER_RESCAN_STEP)
    }
}

fn no_value(reason: &'static str) -> Failure {
    Failure::Null(Reason {
        kind: WarningKind::NoResult,
        reason,
        advice: None,
    })
}
