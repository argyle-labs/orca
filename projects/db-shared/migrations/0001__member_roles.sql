CREATE TABLE member_roles (
    system_id {key} PRIMARY KEY,
    role_name {key} NOT NULL UNIQUE,
    credential_ref {text} NOT NULL,
    created_at_ms {ts} NOT NULL
);
