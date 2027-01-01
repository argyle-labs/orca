CREATE TABLE model_secrets (
    model TEXT PRIMARY KEY REFERENCES models(id),
    secret TEXT NOT NULL
);
