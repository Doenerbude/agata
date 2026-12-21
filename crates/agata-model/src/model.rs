//! Compiled process model (ADR-0022). Filled in from M1a step 3 on.

use serde::{Deserialize, Serialize};

/// A validated, self-contained executable process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledProcess {}
