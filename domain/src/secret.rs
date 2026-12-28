use std::fmt;

/// A credential. It never prints, and never serializes.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// What stands for a credential in a value read back from a form that leaves it out.
    #[must_use]
    pub fn left_out() -> Self {
        Self(String::new())
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_its_value_from_debug() {
        let secret = Secret::new("ghs_abcdef");

        let printed = format!("{secret:?}");

        assert_eq!(printed, "Secret(***)");
    }

    #[test]
    fn exposes_its_value_on_request() {
        let secret = Secret::new("ghs_abcdef");

        let value = secret.expose();

        assert_eq!(value, "ghs_abcdef");
    }
}
