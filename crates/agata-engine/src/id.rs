//! Identifiers. UUIDv7 everywhere: time-ordered, index-friendly, stable cursors.

pub use uuid::Uuid;

pub fn new_id() -> Uuid {
    Uuid::now_v7()
}

#[cfg(test)]
mod tests {
    #[test]
    fn ids_are_time_ordered() {
        let a = super::new_id();
        let b = super::new_id();
        assert!(a < b);
    }
}
