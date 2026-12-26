//! What a caller wants to keep as long as its data is in use.

use std::any::Any;
use std::sync::Arc;

/// Something of the caller that the runtime only holds and then drops, such as the
/// room for the variables of a command. **Whatever uses the data holds the guard**:
/// a command or deployment that goes on without its caller still has its data in
/// memory.
pub type Guard = Arc<dyn Any + Send + Sync>;
