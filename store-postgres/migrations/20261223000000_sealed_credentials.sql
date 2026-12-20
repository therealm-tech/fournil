-- Credentials sealed with HPKE to the operator's public key: the public key each is sealed to,
-- and the key its sender encapsulated. A row with a nonce holds a credential sealed with the
-- symmetric key, which `fournil run` seals again to the public key.

ALTER TABLE model_providers
ADD COLUMN recipient bytea,
ADD COLUMN encapsulated_key bytea,
DROP CONSTRAINT model_providers_check,
ADD CONSTRAINT model_providers_sealed CHECK (
    (
        ciphertext IS NULL
        AND nonce IS NULL
        AND recipient IS NULL
        AND encapsulated_key IS NULL
    )
    OR (
        ciphertext IS NOT NULL
        AND nonce IS NOT NULL
        AND recipient IS NULL
        AND encapsulated_key IS NULL
    )
    OR (
        ciphertext IS NOT NULL
        AND nonce IS NULL
        AND recipient IS NOT NULL
        AND encapsulated_key IS NOT NULL
    )
);
