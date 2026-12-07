-- Local only: a provider enrollment is revoked from the member that made it.
CREATE TABLE IF NOT EXISTS network_enrollments (
    user_id        TEXT NOT NULL,
    provider       TEXT NOT NULL,
    login          TEXT,
    enrollment_ref TEXT,
    updated_at     TEXT NOT NULL,
    PRIMARY KEY (user_id, provider)
);
