//! `fournil key-pair`: writes the key pair the model providers' credentials are sealed with.

use std::path::PathBuf;

use store_postgres::credentials::{KeyError, OpeningKey};

#[derive(Debug, clap::Args)]
pub struct Args {
    /// Where to write the private key, which `fournil standalone` opens the credentials with
    #[arg(long, env = "FOURNIL_KEY_PAIR_PRIVATE_KEY_FILE")]
    pub private_key_file: PathBuf,
    /// Where to write the public key, which `fournil ui` seals the credentials to
    #[arg(long, env = "FOURNIL_KEY_PAIR_PUBLIC_KEY_FILE")]
    pub public_key_file: PathBuf,
}

/// Writes a new key pair to the two files, neither of which may exist.
///
/// # Errors
///
/// A file that exists or cannot be written.
pub fn run(args: &Args) -> Result<(), KeyError> {
    OpeningKey::generate().write(&args.private_key_file, &args.public_key_file)
}

#[cfg(test)]
mod tests {
    use store_postgres::credentials::SealingKey;

    use super::*;

    #[test]
    fn writes_a_public_key_that_matches_the_private_key() {
        let dir = tempfile::tempdir().unwrap();
        let args = Args {
            private_key_file: dir.path().join("credentials.pem"),
            public_key_file: dir.path().join("credentials.pub"),
        };

        run(&args).unwrap();

        let private = OpeningKey::read(&args.private_key_file).unwrap();
        let public = SealingKey::read(&args.public_key_file).unwrap();
        assert_eq!(private.sealing_key(), &public);
    }
}
