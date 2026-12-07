CREATE TABLE secrets (
    id     UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id TEXT NOT NULL,
    value  TEXT NOT NULL
);
