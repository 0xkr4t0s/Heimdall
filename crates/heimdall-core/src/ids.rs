//! ULIDs for all internal records (02 §7).

use ulid::Ulid;

/// A new ULID as its 26-character string. Ids made later sort later.
pub fn new_id() -> String {
    Ulid::generate().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_ulids() {
        let id = new_id();
        assert_eq!(id.len(), 26);
        assert!(id.parse::<Ulid>().is_ok());
        assert_ne!(id, new_id());
    }
}
