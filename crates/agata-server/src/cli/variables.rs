//! Variables for `agata feel`, from untrusted JSON (NFR-15).

use agata_engine::expr::ExprOptions;
use agata_engine::feel::Context;
use agata_engine::variable::{JsonError, read_context};

use super::Failure;

pub(super) fn parse(json: &[u8], options: &ExprOptions) -> Result<Context, Failure> {
    read_context(json, options).map_err(|error| {
        let verb = match error {
            JsonError::Syntax(_) | JsonError::NotUtf8 | JsonError::NotAnObject => "are",
            _ => "cannot be used:",
        };
        Failure::Usage(format!("the variables {verb} {error}"))
    })
}
